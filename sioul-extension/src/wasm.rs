// SPDX-License-Identifier: GPL-3.0-or-later

//! The module's side of Sioul's interface, on `wasm32` only: the imports of
//! the module `sioul`, each ask written as JSON in the module's memory, its
//! answer copied back, and the call's reply given once.

use crate::{Extension, Host, Refused, Request, SignIn, forms};
use serde_json::{Value, json};

#[link(wasm_import_module = "sioul")]
unsafe extern "C" {
    fn answer(ptr: i32);
    fn reply(ptr: i32, len: i32);
    fn now(ptr: i32, len: i32) -> i32;
    fn log(ptr: i32, len: i32) -> i32;
    fn hide(ptr: i32, len: i32) -> i32;
    fn random(ptr: i32, len: i32) -> i32;
    fn web(ptr: i32, len: i32) -> i32;
    fn secret(ptr: i32, len: i32) -> i32;
    fn sign_in(ptr: i32, len: i32) -> i32;
}

/// One ask through `import`: the ask written, its answer's length returned,
/// the answer copied here.
fn ask(import: unsafe extern "C" fn(i32, i32) -> i32, value: &Value) -> Value {
    let bytes = value.to_string().into_bytes();
    // SAFETY: the pointer and length name `bytes`, alive for the call; Sioul only reads them.
    let len = unsafe { import(bytes.as_ptr() as i32, bytes.len() as i32) };
    if len <= 0 {
        return json!({ "refused": "form" });
    }
    let mut buffer = vec![0u8; len as usize];
    // SAFETY: `buffer` holds exactly the answer's length, which Sioul writes and no more.
    unsafe { answer(buffer.as_mut_ptr() as i32) };
    serde_json::from_slice(&buffer).unwrap_or_else(|_| json!({ "refused": "form" }))
}

/// Sioul, as the extension's host.
pub struct Sioul;

impl Host for Sioul {
    fn web(&mut self, request: &Request) -> Result<crate::Answer, Refused> {
        forms::web_answer(&ask(web, &forms::web(request)))
    }

    fn secret(&mut self) -> Result<Option<String>, Refused> {
        forms::secret_answer(&ask(secret, &json!({ "get": true })))
    }

    fn keep_secret(&mut self, kept: &str) -> Result<(), Refused> {
        forms::done(&ask(secret, &json!({ "keep": kept })))
    }

    fn forget_secret(&mut self) -> Result<(), Refused> {
        forms::done(&ask(secret, &json!({ "forget": true })))
    }

    fn keep_key(&mut self, pem: &str) -> Result<(), Refused> {
        forms::done(&ask(secret, &json!({ "keep_key": pem })))
    }

    fn sign(&mut self, text: &str) -> Result<Option<String>, Refused> {
        forms::sign_answer(&ask(secret, &json!({ "sign": text })))
    }

    fn sign_in(&mut self, open: &str, watch: &str) -> Result<SignIn, Refused> {
        forms::sign_in_answer(&ask(sign_in, &json!({ "open": open, "watch": watch })))
    }

    fn now(&mut self) -> i64 {
        forms::now_answer(&ask(now, &json!({})))
    }

    fn random(&mut self, bytes: usize) -> Result<String, Refused> {
        forms::random_answer(&ask(random, &json!({ "bytes": bytes })))
    }

    fn log(&mut self, line: &str) {
        let _ = ask(log, &json!({ "line": line }));
    }

    fn hide(&mut self, values: &[&str]) {
        let _ = ask(hide, &json!({ "values": values }));
    }
}

/// `sioul_alloc`: `len` bytes for Sioul to write a call into (one at least),
/// kept until the call takes them back; a boxed slice, so that its length is
/// its allocation's.
pub fn alloc(len: i32) -> i32 {
    let len = usize::try_from(len).unwrap_or(0).max(1);
    Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8 as i32
}

/// The memory a call takes at once, in bytes: half of what Sioul allows.
const AT_ONCE: usize = 32 << 20;

/// Before anything else, two faults of Sioul's engine up to 0.7.1 at least are
/// kept away from (found on 2 January 2027). It gives a call its steps in slices:
///
/// - a memory that grows as a slice ends is taken for one refused, and the
///   call stops ("it asked for too much memory"). So the memory is taken at
///   once, in the first slice, and kept by the allocator, which gives none back;
/// - a function first used as a slice ends stops the call too ("it took too
///   long"), about one long call in thirty. So each call
///   begins with a few steps more or less, by its clock: the next one, on the
///   same data, does not end its slices at the same places.
fn settle() {
    drop(std::hint::black_box(Vec::<u8>::with_capacity(AT_ONCE)));
    for step in 0..Sioul.now().rem_euclid(61) * 2_000 {
        std::hint::black_box(step);
    }
}

/// `sioul_call`: the call at `ptr` run, its reply given, its buffer freed.
/// A panic of the extension is written in its log first, with where it
/// happened and its message (`log`, hidden values replaced by Sioul as every
/// line), then the module ends, which Sioul says as a stop.
pub fn call<E: Extension>(ptr: i32, len: i32) -> i32 {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| std::panic::set_hook(Box::new(|info| Sioul.log(&format!("panicked: {info}")))));
    settle();
    let len = usize::try_from(len).unwrap_or(0);
    // SAFETY: `ptr` came from `alloc` for this length (one byte when it was 0),
    // and Sioul wrote `len` bytes there; it is taken back once.
    let buffer = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr as *mut u8, len.max(1))) };
    let said = crate::run::<E>(&mut Sioul, &buffer[..len]);
    drop(buffer);
    // SAFETY: the pointer and length name `said`, alive for the call.
    unsafe { reply(said.as_ptr() as i32, said.len() as i32) };
    0
}
