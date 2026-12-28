//! What `web/worker.js` calls.

use super::decode;
use anyhow::{anyhow, Result};
use ruzstd::decoding::FrameDecoder;
use serde::Serialize;
use std::cell::RefCell;
use wasm_bindgen::prelude::*;

/// Unpack a zstd frame with this many bytes.
pub fn decompress(data: &[u8], bytes: usize) -> Result<Vec<u8>> {
    thread_local! {
        // Its tables are worth keeping.
        static DECODER: RefCell<FrameDecoder> = RefCell::new(FrameDecoder::new());
    }
    let mut out = vec![0; bytes];
    let read = DECODER.with_borrow_mut(|d| d.decode_all(data, &mut out));
    let read = read.map_err(|e| anyhow!("damaged data: {e}"))?;
    out.truncate(read);
    Ok(out)
}

/// `[header as JSON, stars]`
fn answer(header: &impl Serialize, stars: Option<&[u8]>) -> Result<js_sys::Array> {
    let answer = js_sys::Array::new();
    answer.push(&JsValue::from(serde_json::to_string(header)?));
    if let Some(stars) = stars {
        answer.push(&js_sys::Uint8Array::from(stars));
    }
    Ok(answer)
}

fn for_js<T>(result: Result<T>) -> Result<T, JsError> {
    result.map_err(|e| JsError::new(&format!("{e:#}")))
}

#[wasm_bindgen]
pub fn load_chunks(job: &str, render: &[u8], detail: Option<Vec<u8>>) -> Result<js_sys::Array, JsError> {
    for_js((|| {
        let (bricks, stars) = decode::load_chunks(&serde_json::from_str(job)?, render, detail.as_deref())?;
        answer(&bricks, Some(&stars))
    })())
}

#[wasm_bindgen]
pub fn load_pages(job: &str, index: &[u8]) -> Result<js_sys::Array, JsError> {
    for_js((|| {
        let pages: Vec<(usize, u32)> = serde_json::from_str(job)?;
        answer(&(), Some(&decode::load_pages(&pages, index)?))
    })())
}

#[wasm_bindgen]
pub fn load_haze(job: &str, data: &[u8]) -> Result<js_sys::Array, JsError> {
    for_js((|| answer(&(), Some(&decode::load_haze(&serde_json::from_str(job)?, data)?)))())
}

#[wasm_bindgen]
pub fn identify(job: &str, render: &[u8], detail: &[u8]) -> Result<js_sys::Array, JsError> {
    for_js((|| answer(&decode::identify(&serde_json::from_str(job)?, render, detail)?, None))())
}
