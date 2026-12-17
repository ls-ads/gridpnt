//! Classify a statement locally with the native SQL guard. No execution.
#[allow(dead_code)]
#[path = "../src/guard.rs"]
mod guard;

fn evaluate(text: &str) -> String {
    // EXPLAIN recurses in the native guard. Bound its depth for the WASM stack.
    if text.to_ascii_uppercase().matches("EXPLAIN").count() > 32 {
        return "Too many EXPLAIN keywords for this preview.".into();
    }
    let verdict = guard::classify(text);
    let decision = if verdict.allowed_read_only() {
        "Allowed"
    } else {
        "Refused"
    };
    let warning = if verdict.missing_where {
        "\nWarning  No top-level WHERE clause."
    } else {
        ""
    };
    format!(
        "Statement  {:?}\nRead-only guard  {}\nReason  {}{}",
        verdict.kind, decision, verdict.reason, warning
    )
}

// Linkage safety: the four no_mangle names are unique in this standalone
// cdylib. Build it alone and instantiate each tool in its own WASM module.
// Integer-only interface. No imported functions, raw pointers or borrowed JS memory.
// Build with rustc --edition=2021 --crate-type cdylib --target wasm32-unknown-unknown
// -C opt-level=z -C panic=abort -C strip=symbols wasm/lab.rs -o lab.wasm
use std::cell::RefCell;

const LIMIT: usize = 4096;

thread_local! {
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static OUTPUT: RefCell<String> = const { RefCell::new(String::new()) };
}

#[no_mangle]
pub extern "C" fn clear() {
    INPUT.with_borrow_mut(Vec::clear);
    OUTPUT.with_borrow_mut(String::clear);
}

#[no_mangle]
pub extern "C" fn push(byte: u32) {
    INPUT.with_borrow_mut(|input| {
        if input.len() <= LIMIT {
            input.push(u8::try_from(byte).unwrap_or(255));
        }
    });
}

#[no_mangle]
pub extern "C" fn run() -> u32 {
    let text = INPUT.with_borrow(|input| {
        if input.len() > LIMIT {
            return "Input exceeds 4096 UTF-8 bytes.".to_owned();
        }
        match std::str::from_utf8(input) {
            Ok(text) => evaluate(text),
            Err(_) => "Invalid UTF-8 input.".to_owned(),
        }
    });
    let len = text.len();
    OUTPUT.set(text);
    len as u32
}

#[no_mangle]
pub extern "C" fn get(index: u32) -> u32 {
    OUTPUT.with_borrow(|text| text.as_bytes().get(index as usize).copied().unwrap_or(0) as u32)
}
