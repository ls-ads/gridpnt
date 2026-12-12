//! Salesforce against a loopback REST API. (DB-049)

// Only the Unix test that runs a fake `sf` uses it.
#[cfg(unix)]
#[path = "common/dir.rs"]
mod dir;
#[path = "common/http_mock.rs"]
mod http_mock;
#[path = "common/salesforce_mock.rs"]
mod salesforce_mock;

use std::time::Duration;

use gridpnt::backend::salesforce::{Credentials, DEFAULT_API_VERSION, Salesforce, TokenSource};
use gridpnt::backend::{Backend, Limits, NodeKind, Value};
use gridpnt::config;
use gridpnt::exec;
use salesforce_mock::{BASE, FakeSalesforce, SERVER_SECRET, TOKEN, split_query};

fn credentials(server: &FakeSalesforce, token: &str) -> Credentials {
    Credentials {
        tls: Default::default(),
        instance_url: server.url(),
        api_version: DEFAULT_API_VERSION.into(),
        source: TokenSource::Fixed(token.into()),
        token: token.into(),
        trust_server_certificate: false,
    }
}

fn open(server: &FakeSalesforce) -> Salesforce {
    Salesforce::new("crm".into(), credentials(server, TOKEN), &[])
}

fn limits(row_cap: usize) -> Limits {
    Limits {
        row_cap,
        timeout: Duration::from_secs(10),
    }
}

fn names(nodes: &[gridpnt::backend::CatalogNode]) -> Vec<&str> {
    nodes.iter().map(|n| n.name.as_str()).collect()
}

#[test]
fn the_catalog_lists_queryable_objects_and_their_fields() {
    let server = FakeSalesforce::start();
    let mut sf = open(&server);
    let objects = sf.children(&[]).unwrap();
    // Not queryable, or not an object name: left out.
    assert_eq!(
        names(&objects),
        ["We_Ird__c", "five", "numbers", "people", "slow", "vault"]
    );
    assert!(objects.iter().all(|n| n.kind == NodeKind::Table));
    assert_eq!(objects[3].detail, "people label");
    let fields = sf.children(&["people".into()]).unwrap();
    assert_eq!(names(&fields), ["id", "name", "score", "OwnerId"]);
    assert_eq!(fields[1].detail, "string(80)");
    assert_eq!(fields[3].detail, "reference(User)");
    let mut pinned = Salesforce::new("crm".into(), credentials(&server, TOKEN), &["vault".into()]);
    assert_eq!(names(&pinned.children(&[]).unwrap()), ["vault"]);
    assert_eq!(
        sf.preview_sql(&["people".into()]).unwrap(),
        "SELECT FIELDS(STANDARD) FROM people LIMIT 200"
    );
    // Object names are schema, so the catalog may be kept on disk.
    assert_eq!(sf.cache_name().as_deref(), Some("crm"));
}

#[test]
fn records_become_rows_in_select_order() {
    let server = FakeSalesforce::start();
    let mut sf = open(&server);
    let rs = exec::run_within(
        &mut sf,
        "SELECT id, name, score, photo, nothing FROM people WHERE id = 1",
        &limits(10),
    )
    .unwrap();
    assert_eq!(rs.columns, ["id", "name", "score", "photo", "nothing"]);
    assert_eq!(
        rs.rows,
        [[
            Value::Integer(1),
            Value::Text("Ada".into()),
            Value::Real(9.5),
            Value::Null,
            Value::Null
        ]]
    );
    let rs = exec::run_within(
        &mut sf,
        "SELECT Name, Owner.Name, (SELECT LastName FROM Contacts) FROM Account",
        &limits(10),
    )
    .unwrap();
    assert_eq!(rs.columns, ["Name", "Owner.Name", "Contacts"]);
    assert_eq!(rs.rows[0][2], Value::Text(r#"[{"LastName":"Lovelace"}]"#.into()));
    assert_eq!(rs.rows[1], [Value::Text("Bare".into()), Value::Null, Value::Null]);
    let count = exec::run_within(&mut sf, "SELECT COUNT() FROM numbers", &limits(10)).unwrap();
    assert_eq!(count.columns, ["count"]);
    assert_eq!(count.rows, [[Value::Integer(12)]]);
}

#[test]
fn pages_are_followed_only_until_one_record_past_the_cap() {
    let server = FakeSalesforce::start();
    let mut sf = open(&server);
    // Pages of five: a cap of 5 needs one record past it, so one more page.
    let rs = exec::run_within(&mut sf, "SELECT n FROM numbers", &limits(5)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    let paths: Vec<String> = server.requests().iter().map(|r| split_query(&r.path).0).collect();
    assert_eq!(paths, [format!("{BASE}/query"), format!("{BASE}/query/01gNUM-5")]);
    // A cap of 4 is settled by the first page, which is left unread.
    let before = server.requests().len();
    let rs = exec::run_within(&mut sf, "SELECT n FROM numbers", &limits(4)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (4, true));
    assert_eq!(server.requests().len(), before + 1);
    // Every page, when the cap is above the total.
    let all = exec::run_within(&mut sf, "SELECT n FROM numbers", &limits(50)).unwrap();
    assert_eq!((all.rows.len(), all.truncated), (12, false));
    assert_eq!(all.rows[11], [Value::Integer(11)]);
    let exact = exec::run_within(&mut sf, "SELECT n FROM five", &limits(5)).unwrap();
    assert_eq!((exact.rows.len(), exact.truncated), (5, false));
    // A next page on another host is never fetched, and shows as cut off.
    let before = server.requests().len();
    let rs = exec::run_within(&mut sf, "SELECT n FROM elsewhere", &limits(50)).unwrap();
    assert_eq!((rs.rows.len(), rs.truncated), (5, true));
    assert_eq!(server.requests().len(), before + 1);
}

#[test]
fn refused_queries_never_reach_the_server() {
    let server = FakeSalesforce::start();
    let mut sf = open(&server);
    for text in [
        "SELECT Id FROM Account FOR VIEW",
        "SELECT Id FROM KnowledgeArticleVersion UPDATE VIEWSTAT",
        "SELECT Id FROM Account LIMIT 1 FOR UPDATE",
        "DELETE FROM Account",
        "FIND {Acme} RETURNING Account",
        "SELECT Id FROM Account; SELECT Id FROM Contact",
    ] {
        let error = exec::run_within(&mut sf, text, &limits(5)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
        let error = sf.query(text, &limits(5)).unwrap_err();
        assert!(error.starts_with("refused (read-only)"), "{text}: {error}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn every_request_is_a_get_of_an_allowed_path() {
    let server = FakeSalesforce::start();
    let mut sf = open(&server);
    sf.children(&[]).unwrap();
    sf.children(&["people".into()]).unwrap();
    exec::run_within(&mut sf, "SELECT n FROM numbers", &limits(20)).unwrap();
    for request in server.requests() {
        assert_eq!(request.method, "GET");
        let (path, params) = split_query(&request.path);
        let rest = path.strip_prefix(BASE).unwrap();
        let allowed = (rest == "/query" && params.len() == 1 && params[0].0 == "q")
            || (rest.starts_with("/query/") && params.is_empty())
            || (rest == "/sobjects" && params.is_empty())
            || (rest.starts_with("/sobjects/") && rest.ends_with("/describe") && params.is_empty());
        assert!(allowed, "{}", request.path);
        assert_eq!(request.header("authorization"), Some(&*format!("Bearer {TOKEN}")));
        for header in ["x-http-method-override", "x-method-override"] {
            assert!(request.header(header).is_none());
        }
    }
}

#[test]
fn errors_carry_salesforces_code() {
    let server = FakeSalesforce::start();
    let mut sf = open(&server);
    let error = exec::run_within(&mut sf, "SELECT Id FROM nosuch", &limits(5)).unwrap_err();
    assert!(error.starts_with("[Salesforce INVALID_TYPE] "), "{error}");
    let error = exec::run_within(&mut sf, "SELECT Nme FROM people", &limits(5)).unwrap_err();
    assert!(error.starts_with("[Salesforce MALFORMED_QUERY] "), "{error}");
    let mut stranger = Salesforce::new("x".into(), credentials(&server, "expired"), &[]);
    let error = stranger.children(&[]).unwrap_err();
    assert!(error.starts_with("[Salesforce INVALID_SESSION_ID] "), "{error}");
    // A hostile listing's name never enters a path.
    let error = sf.children(&["../evil".into()]).unwrap_err();
    assert!(error.starts_with("[Salesforce bad_object]"), "{error}");
}

#[test]
fn the_canary_in_a_record_is_only_in_its_cell() {
    let server = FakeSalesforce::start();
    let mut sf = open(&server);
    let rs = exec::run_within(&mut sf, "SELECT secret FROM vault", &limits(10)).unwrap();
    assert_eq!(rs.columns, ["secret"]);
    assert_eq!(rs.rows, [[Value::Text(SERVER_SECRET.into())]]);
    assert!(!sf.column_names_from_values("SELECT secret FROM vault", &rs.columns));
}

#[test]
fn connections_parse_and_refuse_secrets_writes_and_other_hosts() {
    let parse = |text: &str| config::connections(&config::parse_ini(text));
    let ok = parse("[c]\ntype = salesforce\norg = my-org@example.com\napi_version = 61.0\npin = Account\n").unwrap();
    let config::Kind::Salesforce(cfg) = &ok[0].kind else {
        panic!("not a Salesforce connection")
    };
    assert_eq!(cfg.org.as_deref(), Some("my-org@example.com"));
    assert_eq!(cfg.api_version.as_deref(), Some("61.0"));
    for (text, expected) in [
        (
            "[x]\ntype = salesforce\norg = o\naccess_token = t\n",
            "must not store secrets",
        ),
        (
            "[x]\ntype = salesforce\norg = o\nsecurity_token = t\n",
            "must not store secrets",
        ),
        (
            "[x]\ntype = salesforce\norg = o\nwrite = on\n",
            "only reads from Salesforce",
        ),
        ("[x]\ntype = salesforce\n", "needs one of `org"),
        (
            "[x]\ntype = sfdc\norg = o\ninstance_url = https://a.my.salesforce.com\n",
            "needs one of `org",
        ),
        ("[x]\ntype = salesforce\norg = --json\n", "not a Salesforce CLI alias"),
        ("[x]\ntype = salesforce\norg = a b\n", "not a Salesforce CLI alias"),
        (
            "[x]\ntype = salesforce\norg = o\napi_version = v62\n",
            "not a Salesforce API version",
        ),
    ] {
        let error = parse(text).unwrap_err();
        assert!(error.contains(expected), "{text}: {error}");
    }
    let elsewhere =
        parse("[x]\ntype = salesforce\ninstance_url = https://acme.my.salesforce.com.evil.example\n").unwrap();
    let config::Kind::Salesforce(cfg) = &elsewhere[0].kind else {
        panic!("not a Salesforce connection")
    };
    if std::env::var("SF_ACCESS_TOKEN").is_ok_and(|t| !t.trim().is_empty()) {
        let error = Credentials::from_config(cfg).err().unwrap();
        assert!(error.contains("refusing to send a Salesforce token"), "{error}");
    }
    assert!(gridpnt::backend::salesforce::check_instance("https://acme.my.salesforce.com.evil.example", None).is_err());
}

/// The Salesforce CLI is asked for the instance with `org display` and the
/// token with `org auth show-access-token`, with only the alias on the
/// command line; an older CLI's `display` token is used when the newer
/// command does not exist.
#[cfg(unix)]
#[test]
fn the_cli_gives_the_instance_and_the_token_with_no_secret_in_argv() {
    use std::os::unix::fs::PermissionsExt;

    use gridpnt::backend::salesforce::auth;

    let dir = dir::Dir::new("salesforce-cli");
    std::fs::create_dir_all(&dir.0).unwrap();
    let fake = dir.0.join("sf");
    std::fs::write(
        &fake,
        r#"#!/bin/sh
base=$(dirname "$0")
printf '%s\n' "$*" >> "$base/args"
case "$2" in
  display)
    if [ -e "$base/old" ]; then
      echo '{"status": 0, "result": {"instanceUrl": "https://acme.my.salesforce.com", "apiVersion": "61.0", "accessToken": "00D000000000001!OldCliTokenThatIsLongEnough"}}'
    else
      echo '{"status": 0, "result": {"instanceUrl": "https://acme.my.salesforce.com", "apiVersion": "63.0", "accessToken": "[REDACTED]"}}'
    fi ;;
  auth)
    if [ -e "$base/old" ]; then
      echo '{"status": 1, "name": "CommandNotFound", "message": "auth is not a sf command."}'
      exit 1
    fi
    echo '{"status": 0, "result": {"accessToken": "00D000000000001!NewCliTokenThatIsLongEnough"}}' ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
    // The test build starts only allowed stand-ins; this one is ours.
    gridpnt::host_program::allow_for_tests(&fake);
    let program = fake.to_str().unwrap();
    let (org, token) = auth::login(program, "my-org").unwrap();
    assert_eq!(org.instance_url, "https://acme.my.salesforce.com");
    assert_eq!(org.api_version.as_deref(), Some("63.0"));
    assert_eq!(token, "00D000000000001!NewCliTokenThatIsLongEnough");
    let args = std::fs::read_to_string(dir.0.join("args")).unwrap();
    assert_eq!(
        args,
        "org display --target-org my-org --json\norg auth show-access-token --target-org my-org --json\n"
    );
    std::fs::write(dir.0.join("old"), "").unwrap();
    let (_, token) = auth::login(program, "my-org").unwrap();
    assert_eq!(token, "00D000000000001!OldCliTokenThatIsLongEnough");
    // A CLI that fails says why, and never echoes a token.
    std::fs::write(
        &fake,
        "#!/bin/sh\necho '{\"status\": 1, \"message\": \"No authorization information found for nope.\"}'\nexit 1\n",
    )
    .unwrap();
    let error = auth::login(program, "nope").unwrap_err();
    assert_eq!(error, "Salesforce CLI: No authorization information found for nope.");
}
