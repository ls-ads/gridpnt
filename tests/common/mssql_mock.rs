//! In-process MS-TDS 7.4 loopback test server, used by both `tests/mssql.rs`
//! and the shared conformance suite (`tests/conformance.rs`).

#![allow(dead_code)]

use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use gridpnt::backend::mssql::types::{
    TYPE_BIGVARBIN, TYPE_BIT, TYPE_DECIMALN, TYPE_FLT8, TYPE_INT4, TYPE_INTN, TYPE_NVARCHAR, decode_utf16le,
    encode_utf16le,
};
use gridpnt::backend::mssql::wire::write_tds_message;

const PKT_SQL_BATCH: u8 = 0x01;
const PKT_TABULAR: u8 = 0x04;
const PKT_ATTENTION: u8 = 0x06;
const PKT_LOGIN7: u8 = 0x10;
const PKT_SSPI: u8 = 0x11;
const PKT_PRELOGIN: u8 = 0x12;

const TX_DESC: u64 = 0x1122_3344_5566_7788;

#[derive(Clone, Copy)]
pub enum MockAuth {
    Sql(&'static str),
    Ntlm { domain: &'static str, user: &'static str },
    Entra(&'static str),
}

pub struct FakeMssql {
    pub port: u16,
    pub queries: Arc<Mutex<Vec<String>>>,
    pub saw_readonly_intent: Arc<AtomicBool>,
    pub saw_attention: Arc<AtomicBool>,
    pub rollbacks: Arc<AtomicUsize>,
    shutdown: Arc<AtomicBool>,
}

impl FakeMssql {
    pub fn start(password: &'static str) -> Self {
        Self::start_with_options(MockAuth::Sql(password), 0x02, None, false)
    }

    pub fn start_requiring_tls(password: &'static str) -> Self {
        Self::start_with_options(MockAuth::Sql(password), 0x03, None, false)
    }

    pub fn start_redirecting(password: &'static str, target_port: u16) -> Self {
        Self::start_with_options(MockAuth::Sql(password), 0x02, Some(target_port), false)
    }

    pub fn start_ntlm(domain: &'static str, user: &'static str) -> Self {
        Self::start_with_options(MockAuth::Ntlm { domain, user }, 0x02, None, false)
    }

    pub fn start_entra(expected_token: &'static str) -> Self {
        Self::start_with_options(MockAuth::Entra(expected_token), 0x02, None, false)
    }

    /// A server shaped like Microsoft Fabric's SQL analytics endpoint or an
    /// Azure Synapse serverless pool: `sys.extended_properties` and
    /// `sys.indexes` are not there to query.
    pub fn start_fabric(password: &'static str) -> Self {
        Self::start_with_options(MockAuth::Sql(password), 0x02, None, true)
    }

    fn start_with_options(auth: MockAuth, server_enc: u8, redirect_port: Option<u16>, fabric: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();

        let queries = Arc::new(Mutex::new(Vec::new()));
        let saw_readonly_intent = Arc::new(AtomicBool::new(false));
        let saw_attention = Arc::new(AtomicBool::new(false));
        let rollbacks = Arc::new(AtomicUsize::new(0));
        let shutdown = Arc::new(AtomicBool::new(false));

        let qlog = Arc::clone(&queries);
        let roi = Arc::clone(&saw_readonly_intent);
        let attn = Arc::clone(&saw_attention);
        let rbs = Arc::clone(&rollbacks);
        let stop = Arc::clone(&shutdown);

        thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let qlog = Arc::clone(&qlog);
                        let roi = Arc::clone(&roi);
                        let attn = Arc::clone(&attn);
                        let rbs = Arc::clone(&rbs);
                        thread::spawn(move || {
                            let _ = handle_conn(
                                stream,
                                auth,
                                server_enc,
                                redirect_port,
                                fabric,
                                &qlog,
                                &roi,
                                &attn,
                                &rbs,
                            );
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        FakeMssql {
            port,
            queries,
            saw_readonly_intent,
            saw_attention,
            rollbacks,
            shutdown,
        }
    }
}

impl Drop for FakeMssql {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_conn(
    mut s: TcpStream,
    auth: MockAuth,
    server_enc: u8,
    redirect_port: Option<u16>,
    fabric: bool,
    queries: &Mutex<Vec<String>>,
    saw_readonly_intent: &AtomicBool,
    saw_attention: &AtomicBool,
    rollbacks: &AtomicUsize,
) -> std::io::Result<()> {
    s.set_nonblocking(false)?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;

    // 1. PRELOGIN
    let (pkt_type, prelogin_req) = read_tds_msg(&mut s)?;
    if pkt_type != PKT_PRELOGIN {
        return Ok(());
    }
    let echo_fedauth = matches!(auth, MockAuth::Entra(_)) && prelogin_has_option(&prelogin_req, 0x06);
    let prelogin_reply = build_prelogin_reply(server_enc, echo_fedauth);
    write_tds_message(&mut s, PKT_TABULAR, &prelogin_reply, 4096)?;

    if server_enc == 0x03 {
        // Require-TLS test server closes after advertising ENC_REQ.
        return Ok(());
    }

    // 2. LOGIN7
    let (pkt_type, login) = read_tds_msg(&mut s)?;
    if pkt_type != PKT_LOGIN7 || login.len() < 94 {
        return Ok(());
    }
    if login[26] & 0x20 != 0 {
        saw_readonly_intent.store(true, Ordering::SeqCst);
    }

    match auth {
        MockAuth::Sql(expected_pw) => {
            let ib_pass = u16::from_le_bytes([login[44], login[45]]) as usize;
            let cch_pass = u16::from_le_bytes([login[46], login[47]]) as usize;
            let pass_bytes: Vec<u8> = login
                .get(ib_pass..ib_pass + cch_pass * 2)
                .unwrap_or(&[])
                .iter()
                .map(|&b| (b ^ 0xA5).rotate_right(4))
                .collect();
            let got_pw = decode_utf16le(&pass_bytes);

            if got_pw != expected_pw {
                let mut resp = Vec::new();
                push_error(&mut resp, 18456, "Login failed for user.");
                push_done(&mut resp, 0x0002, 0, 0);
                write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
                return Ok(());
            }
        }
        MockAuth::Ntlm { domain, user } => {
            let int_sec = login[25] & 0x80 != 0;
            let ib_sspi = u16::from_le_bytes([login[78], login[79]]) as usize;
            let cb_sspi = u16::from_le_bytes([login[80], login[81]]) as usize;
            let type1 = login.get(ib_sspi..ib_sspi + cb_sspi).unwrap_or(&[]);
            if !int_sec
                || type1.len() < 12
                || &type1[..8] != b"NTLMSSP\0"
                || u32::from_le_bytes(type1[8..12].try_into().unwrap()) != 1
            {
                let mut resp = Vec::new();
                push_error(&mut resp, 18452, "Login failed. Not a valid NTLM Type 1 token.");
                push_done(&mut resp, 0x0002, 0, 0);
                write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
                return Ok(());
            }

            // Send Type 2 NTLM challenge inside TOK_SSPI (0xED)
            let mut type2 = Vec::new();
            type2.extend_from_slice(b"NTLMSSP\0");
            type2.extend_from_slice(&2u32.to_le_bytes());
            type2.extend_from_slice(&[0u8; 8]); // TargetNameFields
            type2.extend_from_slice(&0x0008_0201u32.to_le_bytes()); // UNICODE | NTLM | EXTENDED_SECURITY
            type2.extend_from_slice(&[0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]); // challenge
            type2.extend_from_slice(&[0u8; 8]); // reserved

            let mut chal_resp = Vec::new();
            chal_resp.push(0xED); // TOK_SSPI
            chal_resp.extend_from_slice(&(type2.len() as u16).to_le_bytes());
            chal_resp.extend_from_slice(&type2);
            write_tds_message(&mut s, PKT_TABULAR, &chal_resp, 4096)?;

            // Read Type 3 NTLM authenticate inside PKT_SSPI (0x11)
            let (sspi_pkt, type3) = read_tds_msg(&mut s)?;
            let valid_type3 = sspi_pkt == PKT_SSPI
                && type3.len() >= 64
                && &type3[..8] == b"NTLMSSP\0"
                && u32::from_le_bytes(type3[8..12].try_into().unwrap()) == 3
                && {
                    let nt_len = u16::from_le_bytes([type3[20], type3[21]]) as usize;
                    let dom_len = u16::from_le_bytes([type3[28], type3[29]]) as usize;
                    let dom_off = u32::from_le_bytes(type3[32..36].try_into().unwrap()) as usize;
                    let usr_len = u16::from_le_bytes([type3[36], type3[37]]) as usize;
                    let usr_off = u32::from_le_bytes(type3[40..44].try_into().unwrap()) as usize;
                    let got_dom = decode_utf16le(type3.get(dom_off..dom_off + dom_len).unwrap_or(&[]));
                    let got_usr = decode_utf16le(type3.get(usr_off..usr_off + usr_len).unwrap_or(&[]));
                    nt_len >= 48 && got_dom == domain && got_usr == user
                };
            if !valid_type3 {
                let mut resp = Vec::new();
                push_error(&mut resp, 18452, "NTLM authentication failed.");
                push_done(&mut resp, 0x0002, 0, 0);
                write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
                return Ok(());
            }
        }
        MockAuth::Entra(expected_token) => {
            let got_token = extract_fedauth_token(&login);
            if !echo_fedauth || got_token.as_deref() != Some(expected_token) {
                let mut resp = Vec::new();
                push_error(&mut resp, 18456, "Entra FEDAUTH token rejected.");
                push_done(&mut resp, 0x0002, 0, 0);
                write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
                return Ok(());
            }
        }
    }

    if let Some(target_port) = redirect_port {
        let mut resp = Vec::new();
        push_routing_envchange(&mut resp, "127.0.0.1", target_port);
        push_loginack(&mut resp);
        push_done(&mut resp, 0x0000, 0, 0);
        write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
        return Ok(());
    }

    let mut resp = Vec::new();
    push_loginack(&mut resp);
    push_done(&mut resp, 0x0000, 0, 0);
    write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;

    // 3. Batch loop
    let mut rowcount: usize = 0;
    let mut active_tx: u64 = 0;

    loop {
        let (pkt_type, body) = match read_tds_msg(&mut s) {
            Ok(m) => m,
            Err(_) => return Ok(()),
        };
        if pkt_type == PKT_ATTENTION {
            saw_attention.store(true, Ordering::SeqCst);
            let mut resp = Vec::new();
            push_done(&mut resp, 0x0020, 0, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }
        if pkt_type != PKT_SQL_BATCH || body.len() < 22 {
            continue;
        }
        let header_len = u32::from_le_bytes(body[0..4].try_into().unwrap()) as usize;
        if header_len > body.len() {
            continue;
        }
        if header_len >= 18 {
            let sent_tx = u64::from_le_bytes(body[10..18].try_into().unwrap());
            assert_eq!(sent_tx, active_tx, "SQLBatch TransactionDescriptor mismatch");
        }
        let sql = decode_utf16le(&body[header_len..]);
        let trimmed = sql.trim();
        let upper = trimmed.to_ascii_uppercase();

        if upper.starts_with("SET QUOTED_IDENTIFIER ON") {
            let mut resp = Vec::new();
            push_done(&mut resp, 0, 0x00BE, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }
        if upper.starts_with("BEGIN TRANSACTION; SET ROWCOUNT ") {
            let num = upper
                .strip_prefix("BEGIN TRANSACTION; SET ROWCOUNT ")
                .unwrap()
                .trim_end_matches(';')
                .trim();
            rowcount = num.parse().unwrap_or(0);
            active_tx = TX_DESC;
            let mut resp = Vec::new();
            push_tx_envchange(&mut resp, 8, Some(TX_DESC));
            push_done(&mut resp, 0, 0x00D4, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }
        if upper.starts_with("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION") {
            if active_tx != 0 {
                rollbacks.fetch_add(1, Ordering::SeqCst);
            }
            active_tx = 0;
            rowcount = 0;
            let mut resp = Vec::new();
            push_tx_envchange(&mut resp, 10, None);
            push_done(&mut resp, 0, 0x00D6, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        queries.lock().unwrap().push(trimmed.to_string());

        // Slow query: wait for real TDS ATTENTION (`0x06`) packet from client.
        if upper.contains("WAITFOR") || upper.contains("SLOW_QUERY") {
            s.set_read_timeout(Some(Duration::from_millis(25)))?;
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                match read_tds_msg(&mut s) {
                    Ok((PKT_ATTENTION, _)) => {
                        saw_attention.store(true, Ordering::SeqCst);
                        let mut resp = Vec::new();
                        push_done(&mut resp, 0x0020, 0, 0);
                        write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
                        break;
                    }
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                        continue;
                    }
                    _ => return Ok(()),
                }
            }
            s.set_read_timeout(Some(Duration::from_secs(10)))?;
            continue;
        }

        // Write / DDL commands bypassed past guard: return non-SELECT CurCmd.
        if upper.starts_with("DELETE")
            || upper.starts_with("INSERT")
            || upper.starts_with("UPDATE")
            || upper.starts_with("DROP")
            || upper.starts_with("CREATE")
        {
            let mut resp = Vec::new();
            push_done(&mut resp, 0x0010, 0x00C4, 1); // 0x00C4 = DELETE
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        // Error cases
        if upper.contains("NO_SUCH_TABLE") {
            let mut resp = Vec::new();
            push_error(&mut resp, 208, "Invalid object name 'no_such_table'.");
            push_done(&mut resp, 0x0002, 0x00C1, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }
        if upper.contains("TRIGGER_CAST_ERR") {
            let mut resp = Vec::new();
            push_error(
                &mut resp,
                245,
                "Conversion failed when converting the nvarchar value 'SECRET_MSSQL_CANARY_99' to data type int.",
            );
            push_done(&mut resp, 0x0002, 0x00C1, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }
        if upper.contains("TRIGGER_PERM_ERR") {
            let mut resp = Vec::new();
            push_error(
                &mut resp,
                229,
                "The SELECT permission was denied on the object 'SECRET_MSSQL_CANARY_99'.",
            );
            push_done(&mut resp, 0x0002, 0x00C1, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        // Catalog queries
        if fabric
            && let Some(view) = ["sys.extended_properties", "sys.indexes"]
                .into_iter()
                .find(|view| sql.contains(view))
        {
            let mut resp = Vec::new();
            push_error(&mut resp, 208, &format!("Invalid object name '{view}'."));
            push_done(&mut resp, 0x0002, 0x00C1, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }
        if sql.contains("FROM sys.extended_properties") {
            let mut resp = Vec::new();
            push_colmeta(&mut resp, &[ColDef::nvarchar("name"), ColDef::nvarchar("comment")]);
            let mut rows = 0;
            if sql.contains("N'people'") {
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("name")),
                        Cell::Nvarchar(Some("As printed\r\non the badge")),
                    ],
                );
                rows = 1;
            }
            push_done(&mut resp, 0, 0x00C1, rows);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }
        if sql.contains("FROM sys.foreign_key_columns") {
            let mut resp = Vec::new();
            push_colmeta(
                &mut resp,
                &[
                    ColDef::nvarchar("src"),
                    ColDef::nvarchar("ref_schema"),
                    ColDef::nvarchar("ref_table"),
                    ColDef::nvarchar("ref_col"),
                ],
            );
            if sql.contains("N'orders'") {
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("person_id")),
                        Cell::Nvarchar(Some("dbo")),
                        Cell::Nvarchar(Some("people")),
                        Cell::Nvarchar(Some("id")),
                    ],
                );
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("account_id")),
                        Cell::Nvarchar(Some("billing")),
                        Cell::Nvarchar(Some("accounts")),
                        Cell::Nvarchar(Some("id")),
                    ],
                );
            }
            push_done(&mut resp, 0, 0x00C1, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        if sql.contains("FROM sys.schemas") && !sql.contains("sys.objects") {
            let mut resp = Vec::new();
            push_colmeta(&mut resp, &[ColDef::nvarchar("name"), ColDef::nvarchar("comment")]);
            push_row(
                &mut resp,
                &[Cell::Nvarchar(Some("dbo")), Cell::Nvarchar(Some("Default schema"))],
            );
            push_done(&mut resp, 0, 0x00C1, 1);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        if sql.contains("FROM sys.objects") && !sql.contains("sys.columns") {
            let mut resp = Vec::new();
            push_colmeta(
                &mut resp,
                &[
                    ColDef::nvarchar("name"),
                    ColDef::nvarchar("type"),
                    ColDef::nvarchar("comment"),
                ],
            );
            if sql.contains("N'dbo'") {
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("adults")),
                        Cell::Nvarchar(Some("V ")),
                        Cell::Nvarchar(Some("Adult view")),
                    ],
                );
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("numbers")),
                        Cell::Nvarchar(Some("U ")),
                        Cell::Nvarchar(Some("")),
                    ],
                );
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("people")),
                        Cell::Nvarchar(Some("U ")),
                        Cell::Nvarchar(Some("People table")),
                    ],
                );
            }
            push_done(&mut resp, 0, 0x00C1, 3);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        if sql.contains("FROM sys.columns") {
            let mut resp = Vec::new();
            push_colmeta(
                &mut resp,
                &[
                    ColDef::nvarchar("name"),
                    ColDef::nvarchar("type"),
                    ColDef::int4("max_length"),
                    ColDef::int4("precision"),
                    ColDef::int4("scale"),
                    ColDef::bit("is_nullable"),
                    ColDef::int4("is_pk"),
                ],
            );
            if sql.contains("N'orders'") {
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("id")),
                        Cell::Nvarchar(Some("bigint")),
                        Cell::Int4(8),
                        Cell::Int4(19),
                        Cell::Int4(0),
                        Cell::Bit(false),
                        Cell::Int4(1),
                    ],
                );
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("person_id")),
                        Cell::Nvarchar(Some("int")),
                        Cell::Int4(4),
                        Cell::Int4(10),
                        Cell::Int4(0),
                        Cell::Bit(false),
                        Cell::Int4(0),
                    ],
                );
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("account_id")),
                        Cell::Nvarchar(Some("int")),
                        Cell::Int4(4),
                        Cell::Int4(10),
                        Cell::Int4(0),
                        Cell::Bit(true),
                        Cell::Int4(0),
                    ],
                );
            } else {
                // `people`
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("id")),
                        Cell::Nvarchar(Some("int")),
                        Cell::Int4(4),
                        Cell::Int4(10),
                        Cell::Int4(0),
                        Cell::Bit(false),
                        Cell::Int4(1),
                    ],
                );
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("name")),
                        Cell::Nvarchar(Some("nvarchar")),
                        Cell::Int4(200),
                        Cell::Int4(0),
                        Cell::Int4(0),
                        Cell::Bit(false),
                        Cell::Int4(0),
                    ],
                );
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("score")),
                        Cell::Nvarchar(Some("float")),
                        Cell::Int4(8),
                        Cell::Int4(53),
                        Cell::Int4(0),
                        Cell::Bit(true),
                        Cell::Int4(0),
                    ],
                );
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("payload")),
                        Cell::Nvarchar(Some("xml")),
                        Cell::Int4(-1),
                        Cell::Int4(0),
                        Cell::Int4(0),
                        Cell::Bit(true),
                        Cell::Int4(0),
                    ],
                );
                push_row(
                    &mut resp,
                    &[
                        Cell::Nvarchar(Some("notes")),
                        Cell::Nvarchar(Some("nvarchar")),
                        Cell::Int4(-1),
                        Cell::Int4(0),
                        Cell::Int4(0),
                        Cell::Bit(true),
                        Cell::Int4(0),
                    ],
                );
            }
            push_done(&mut resp, 0, 0x00C1, 0);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        // Profiling query
        if upper.starts_with("SELECT COUNT(*)") {
            let select_part = sql.split(" FROM ").next().unwrap_or(&sql);
            let n_exprs = select_part.split(',').count();
            let defs: Vec<ColDef> = (0..n_exprs).map(|_| ColDef::int4("c")).collect();
            let cells: Vec<Cell> = (0..n_exprs)
                .map(|i| Cell::Int4(if i == 0 || i % 2 == 1 { 3 } else { 2 }))
                .collect();
            let mut resp = Vec::new();
            push_colmeta(&mut resp, &defs);
            push_row(&mut resp, &cells);
            push_done(&mut resp, 0, 0x00C1, 1);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        // Typed conformance query (uses NBCROW + PLP NVARCHAR(MAX) + DECIMALN!)
        if upper.contains("TYPED_SAMPLE") {
            let mut resp = Vec::new();
            push_colmeta(
                &mut resp,
                &[
                    ColDef::int4("id"),
                    ColDef::nvarchar_max("name"),
                    ColDef::flt8("score"),
                    ColDef::varbinary("photo"),
                    ColDef::intn("missing"),
                    ColDef::decimal("amount", 10, 2),
                ],
            );
            // Use NBCROW (0xD2) with bit 4 (`missing`) marked NULL in the bitmap.
            resp.push(0xD2);
            resp.push(1 << 4); // bitmap: column 4 is NULL
            write_cell(&mut resp, &Cell::Int4(1));
            write_cell(&mut resp, &Cell::NvarcharPlp(Some("Ada")));
            write_cell(&mut resp, &Cell::Flt8(9.5));
            write_cell(&mut resp, &Cell::Varbin(Some(&[0xDE, 0xAD])));
            // col 4 omitted due to NBCROW bitmap
            write_cell(&mut resp, &Cell::Decimal(true, 4250));
            push_done(&mut resp, 0, 0x00C1, 1);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        // 17 rows of 1 MiB of text: past the shared byte budget (PERF-003).
        if upper.contains("WIDE_ROWS") {
            let limit = if rowcount == 0 { 17 } else { rowcount.min(17) };
            let wide = "x".repeat(1 << 20);
            let mut resp = Vec::new();
            push_colmeta(&mut resp, &[ColDef::nvarchar_max("w")]);
            for _ in 0..limit {
                push_row(&mut resp, &[Cell::NvarcharPlp(Some(&wide))]);
            }
            push_done(&mut resp, 0, 0x00C1, limit as u64);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        if upper.contains("MANY_ROWS") {
            let limit = if rowcount == 0 { 10 } else { rowcount.min(10) };
            let mut resp = Vec::new();
            push_colmeta(&mut resp, &[ColDef::int4("n")]);
            for n in 1..=limit {
                push_row(&mut resp, &[Cell::Int4(n as i32)]);
            }
            push_done(&mut resp, 0, 0x00C1, limit as u64);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        if upper.contains("EXACT_FIVE") {
            let limit = if rowcount == 0 { 5 } else { rowcount.min(5) };
            let mut resp = Vec::new();
            push_colmeta(&mut resp, &[ColDef::int4("n")]);
            for n in 1..=limit {
                push_row(&mut resp, &[Cell::Int4(n as i32)]);
            }
            push_done(&mut resp, 0, 0x00C1, limit as u64);
            write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
            continue;
        }

        // Fallback: SELECT 1
        let mut resp = Vec::new();
        push_colmeta(&mut resp, &[ColDef::int4("ok")]);
        push_row(&mut resp, &[Cell::Int4(1)]);
        push_done(&mut resp, 0, 0x00C1, 1);
        write_tds_message(&mut s, PKT_TABULAR, &resp, 4096)?;
    }
}

fn read_tds_msg(s: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    loop {
        let mut hdr = [0u8; 8];
        s.read_exact(&mut hdr)?;
        let pkt_type = hdr[0];
        let status = hdr[1];
        let total = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
        let start = out.len();
        out.resize(start + total.saturating_sub(8), 0);
        s.read_exact(&mut out[start..])?;
        if status & 0x01 != 0 {
            return Ok((pkt_type, out));
        }
    }
}

fn prelogin_has_option(req: &[u8], target_tok: u8) -> bool {
    let mut i = 0;
    while i < req.len() {
        let tok = req[i];
        if tok == 0xFF || i + 5 > req.len() {
            break;
        }
        if tok == target_tok {
            return true;
        }
        i += 5;
    }
    false
}

fn extract_fedauth_token(login: &[u8]) -> Option<String> {
    if login.len() < 94 || (login[27] & 0x10) == 0 {
        return None;
    }
    let ib_ext = u16::from_le_bytes([login[56], login[57]]) as usize;
    let cb_ext = u16::from_le_bytes([login[58], login[59]]) as usize;
    if cb_ext < 4 || ib_ext + 4 > login.len() {
        return None;
    }
    let ext_off = u32::from_le_bytes(login[ib_ext..ib_ext + 4].try_into().ok()?) as usize;
    if ext_off + 10 > login.len() || login[ext_off] != 0x02 {
        return None;
    }
    let opts = login[ext_off + 5];
    if opts != 0x03 {
        // SecurityToken (0x01 << 1) | fFedAuthEcho (1)
        return None;
    }
    let tok_len = u32::from_le_bytes(login[ext_off + 6..ext_off + 10].try_into().ok()?) as usize;
    let tok_bytes = login.get(ext_off + 10..ext_off + 10 + tok_len)?;
    Some(decode_utf16le(tok_bytes))
}

fn build_prelogin_reply(enc: u8, echo_fedauth: bool) -> Vec<u8> {
    let version = [16u8, 0, 0, 0, 0, 0];
    let enc_b = [enc];
    let fed_b = [0x01u8];
    let mut opts: Vec<(u8, &[u8])> = vec![(0x00, &version), (0x01, &enc_b)];
    if echo_fedauth {
        opts.push((0x06, &fed_b));
    }
    let mut out = Vec::new();
    let mut off = (opts.len() * 5 + 1) as u16;
    for &(tok, data) in &opts {
        out.push(tok);
        out.extend_from_slice(&off.to_be_bytes());
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        off += data.len() as u16;
    }
    out.push(0xFF);
    for &(_, data) in &opts {
        out.extend_from_slice(data);
    }
    out
}

fn push_loginack(out: &mut Vec<u8>) {
    let name = encode_utf16le("FakeMSSQL");
    let len = (1 + 4 + 1 + name.len() + 4) as u16;
    out.push(0xAD);
    out.extend_from_slice(&len.to_le_bytes());
    out.push(1); // interface: T-SQL
    out.extend_from_slice(&0x7400_0004u32.to_be_bytes());
    out.push((name.len() / 2) as u8);
    out.extend_from_slice(&name);
    out.extend_from_slice(&[16, 0, 0, 0]);
}

fn push_tx_envchange(out: &mut Vec<u8>, env_type: u8, new_desc: Option<u64>) {
    let mut body = vec![env_type];
    match new_desc {
        Some(d) => {
            body.push(8);
            body.extend_from_slice(&d.to_le_bytes());
            body.push(0); // old len
        }
        None => {
            body.push(0);
            body.push(0);
        }
    }
    out.push(0xE3);
    out.extend_from_slice(&(body.len() as u16).to_le_bytes());
    out.extend_from_slice(&body);
}

fn push_routing_envchange(out: &mut Vec<u8>, host: &str, port: u16) {
    let host_u16 = encode_utf16le(host);
    let val_len = (1 + 2 + 2 + host_u16.len()) as u16;
    let mut body = vec![20u8];
    body.extend_from_slice(&val_len.to_le_bytes());
    body.push(0); // protocol TCP
    body.extend_from_slice(&port.to_le_bytes());
    body.extend_from_slice(&((host_u16.len() / 2) as u16).to_le_bytes());
    body.extend_from_slice(&host_u16);
    body.extend_from_slice(&0u16.to_le_bytes()); // old value len
    out.push(0xE3);
    out.extend_from_slice(&(body.len() as u16).to_le_bytes());
    out.extend_from_slice(&body);
}

fn push_error(out: &mut Vec<u8>, number: i32, msg: &str) {
    let msg_u16 = encode_utf16le(msg);
    let mut body = Vec::new();
    body.extend_from_slice(&number.to_le_bytes());
    body.push(1); // state
    body.push(16); // class
    body.extend_from_slice(&((msg_u16.len() / 2) as u16).to_le_bytes());
    body.extend_from_slice(&msg_u16);
    body.push(0); // server name len
    body.push(0); // proc name len
    body.extend_from_slice(&1i32.to_le_bytes()); // line
    out.push(0xAA);
    out.extend_from_slice(&(body.len() as u16).to_le_bytes());
    out.extend_from_slice(&body);
}

fn push_done(out: &mut Vec<u8>, status: u16, cur_cmd: u16, row_count: u64) {
    out.push(0xFD);
    out.extend_from_slice(&status.to_le_bytes());
    out.extend_from_slice(&cur_cmd.to_le_bytes());
    out.extend_from_slice(&row_count.to_le_bytes());
}

enum ColDef {
    Int4(&'static str),
    Intn(&'static str),
    Bit(&'static str),
    Flt8(&'static str),
    Nvarchar(&'static str),
    NvarcharMax(&'static str),
    Varbin(&'static str),
    Decimal(&'static str, u8, u8),
}

impl ColDef {
    fn int4(n: &'static str) -> Self {
        Self::Int4(n)
    }
    fn intn(n: &'static str) -> Self {
        Self::Intn(n)
    }
    fn bit(n: &'static str) -> Self {
        Self::Bit(n)
    }
    fn flt8(n: &'static str) -> Self {
        Self::Flt8(n)
    }
    fn nvarchar(n: &'static str) -> Self {
        Self::Nvarchar(n)
    }
    fn nvarchar_max(n: &'static str) -> Self {
        Self::NvarcharMax(n)
    }
    fn varbinary(n: &'static str) -> Self {
        Self::Varbin(n)
    }
    fn decimal(n: &'static str, p: u8, s: u8) -> Self {
        Self::Decimal(n, p, s)
    }
}

fn push_colmeta(out: &mut Vec<u8>, cols: &[ColDef]) {
    out.push(0x81);
    out.extend_from_slice(&(cols.len() as u16).to_le_bytes());
    for col in cols {
        out.extend_from_slice(&0u32.to_le_bytes()); // user_type
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        let name = match *col {
            ColDef::Int4(n) => {
                out.push(TYPE_INT4);
                n
            }
            ColDef::Intn(n) => {
                out.push(TYPE_INTN);
                out.push(4);
                n
            }
            ColDef::Bit(n) => {
                out.push(TYPE_BIT);
                n
            }
            ColDef::Flt8(n) => {
                out.push(TYPE_FLT8);
                n
            }
            ColDef::Nvarchar(n) => {
                out.push(TYPE_NVARCHAR);
                out.extend_from_slice(&400u16.to_le_bytes());
                out.extend_from_slice(&[0x09, 0x04, 0xD0, 0x00, 0x34]); // collation
                n
            }
            ColDef::NvarcharMax(n) => {
                out.push(TYPE_NVARCHAR);
                out.extend_from_slice(&0xFFFFu16.to_le_bytes());
                out.extend_from_slice(&[0x09, 0x04, 0xD0, 0x00, 0x34]);
                n
            }
            ColDef::Varbin(n) => {
                out.push(TYPE_BIGVARBIN);
                out.extend_from_slice(&200u16.to_le_bytes());
                n
            }
            ColDef::Decimal(n, p, s) => {
                out.push(TYPE_DECIMALN);
                out.push(9);
                out.push(p);
                out.push(s);
                n
            }
        };
        let u16_name = encode_utf16le(name);
        out.push((u16_name.len() / 2) as u8);
        out.extend_from_slice(&u16_name);
    }
}

enum Cell<'a> {
    Int4(i32),
    Bit(bool),
    Flt8(f64),
    Nvarchar(Option<&'a str>),
    NvarcharPlp(Option<&'a str>),
    Varbin(Option<&'a [u8]>),
    Decimal(bool, u32),
}

fn push_row(out: &mut Vec<u8>, cells: &[Cell<'_>]) {
    out.push(0xD1);
    for cell in cells {
        write_cell(out, cell);
    }
}

fn write_cell(out: &mut Vec<u8>, cell: &Cell<'_>) {
    match cell {
        Cell::Int4(v) => out.extend_from_slice(&v.to_le_bytes()),
        Cell::Bit(v) => out.push(u8::from(*v)),
        Cell::Flt8(v) => out.extend_from_slice(&v.to_bits().to_le_bytes()),
        Cell::Nvarchar(None) => out.extend_from_slice(&0xFFFFu16.to_le_bytes()),
        Cell::Nvarchar(Some(s)) => {
            let b = encode_utf16le(s);
            out.extend_from_slice(&(b.len() as u16).to_le_bytes());
            out.extend_from_slice(&b);
        }
        Cell::NvarcharPlp(None) => out.extend_from_slice(&0xFFFF_FFFF_FFFF_FFFFu64.to_le_bytes()),
        Cell::NvarcharPlp(Some(s)) => {
            let b = encode_utf16le(s);
            out.extend_from_slice(&(b.len() as u64).to_le_bytes());
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(&b);
            out.extend_from_slice(&0u32.to_le_bytes());
        }
        Cell::Varbin(None) => out.extend_from_slice(&0xFFFFu16.to_le_bytes()),
        Cell::Varbin(Some(b)) => {
            out.extend_from_slice(&(b.len() as u16).to_le_bytes());
            out.extend_from_slice(b);
        }
        Cell::Decimal(pos, mag) => {
            out.push(5); // 1 sign + 4 mag bytes
            out.push(u8::from(*pos));
            out.extend_from_slice(&mag.to_le_bytes());
        }
    }
}
