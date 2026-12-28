//! The operations for any language that can load a shared library: one function that takes and returns JSON, and one that frees what it returned.

use crate::operation::{Context, Outcome, find};
use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value, json};
use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs the operation `name` with `input`, a JSON object of the operation's own fields and those of [`crate::operation::COMMON`].
///
/// The result is a JSON object. When the operation worked it has `value`, the output as data; `text`, the output for a person; and `passed`, whether it is good news. When it failed it has only `error`, the reason.
#[must_use]
pub fn call(name: &str, input: &str) -> String {
    let work = || run(name, input).map(|outcome| json!({ "value": outcome.value, "text": outcome.text, "passed": outcome.passed }));
    // A panic that reached the caller's language would end its process.
    let result =
        catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| Err(anyhow::anyhow!("`{name}` stopped because of a bug in sendforth")));
    result.unwrap_or_else(|error| json!({ "error": format!("{error:#}") })).to_string()
}

/// Runs the operation `name` with `input`, a JSON object as [`call`] takes it.
///
/// # Errors
///
/// Fails when there is no such operation, when the input is not one that it takes, or when the operation fails.
pub fn run(name: &str, input: &str) -> Result<Outcome> {
    let operation = find(name).with_context(|| format!("there is no operation `{name}`"))?;
    let mut input: Map<String, Value> = serde_json::from_str(input).context("the input is not a JSON object")?;
    let context = Context::default().take(&mut input)?;
    (operation.run)(Value::Object(input), &context)
}

/// [`call`] for C: both arguments and the result are UTF-8 text that ends in a zero byte.
///
/// The result belongs to the caller, who gives it to [`sendforth_free`].
///
/// # Safety
///
/// Each argument is null or points at text that ends in a zero byte and does not change during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendforth_call(operation: *const c_char, input: *const c_char) -> *mut c_char {
    let text = |pointer: *const c_char| -> Result<&str> {
        if pointer.is_null() {
            bail!("an argument is null");
        }
        // SAFETY: it is not null, and the caller promises the rest.
        Ok(unsafe { CStr::from_ptr(pointer) }.to_str()?)
    };
    let result = match (text(operation), text(input)) {
        (Ok(operation), Ok(input)) => call(operation, input),
        (Err(error), _) | (_, Err(error)) => json!({ "error": format!("{error:#}") }).to_string(),
    };
    // JSON writes a zero byte as an escape, so the text holds none and the default is never used.
    CString::new(result).unwrap_or_default().into_raw()
}

/// The number of bytes in a result of [`sendforth_call`], without the zero byte at its end, for a language that has no such function of its own.
///
/// # Safety
///
/// `result` came from [`sendforth_call`] and has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendforth_length(result: *const c_char) -> usize {
    // SAFETY: `sendforth_call` ends every result with a zero byte, and the caller promises that this is one.
    unsafe { CStr::from_ptr(result) }.count_bytes()
}

/// Frees a result of [`sendforth_call`].
///
/// # Safety
///
/// `result` is null or came from [`sendforth_call`] and was not freed before.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sendforth_free(result: *mut c_char) {
    if !result.is_null() {
        // SAFETY: `sendforth_call` made it with `into_raw`, and the caller promises that this is the first time.
        drop(unsafe { CString::from_raw(result) });
    }
}
