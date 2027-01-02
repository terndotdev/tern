//! The calls a page makes, by wasm-bindgen. Everything crosses as JSON text, which a
//! browser reads and writes natively: measured in docs/web.md.

use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::Offset;
use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::prelude::*;

use crate::Clock;

#[wasm_bindgen(start)]
fn start() {
    // A panic ends in a trap that says nothing of itself.
    std::panic::set_hook(Box::new(|panic| error(&panic.to_string())));
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console)]
    fn error(message: &str);

    type Date;

    #[wasm_bindgen(constructor)]
    fn new(time: f64) -> Date;

    /// In minutes, to UTC and not from it.
    #[wasm_bindgen(method, js_name = getTimezoneOffset)]
    fn offset(this: &Date) -> f64;
}

/// That of the browser's time zone at `time`, which summer time can change.
fn offset(time: Timestamp) -> Offset {
    let minutes = Date::new(time.as_millisecond() as f64).offset();
    Offset::from_seconds(-(minutes * 60.) as i32).unwrap_or(Offset::UTC)
}

/// Gives the `Words` of the sidebar.
#[wasm_bindgen]
pub fn words(korean: bool) -> Result<String, JsError> {
    write(&crate::words(korean))
}

/// What a page holds of `tern_web::Desk`. `now` is `performance.now()` and `time` is
/// `Date.now()`, both of the moment of the call.
#[wasm_bindgen]
pub struct Desk(crate::Desk);

#[wasm_bindgen]
impl Desk {
    #[wasm_bindgen(constructor)]
    pub fn new(opening: &str, now: f64, time: f64) -> Result<Desk, JsError> {
        let desk = crate::Desk::new(read(opening)?, offset, clock(now, time)?);
        Ok(Self(desk))
    }

    /// Takes an `Ask` and gives a `Turn`.
    pub fn apply(&mut self, ask: &str, now: f64, time: f64) -> Result<String, JsError> {
        write(&self.0.apply(read(ask)?, clock(now, time)?))
    }

    /// Takes an item of `orchestration.subscribeShell` and gives a `Turn`.
    pub fn shell(&mut self, item: &str, now: f64, time: f64) -> Result<String, JsError> {
        write(&self.0.shell(read(item)?, clock(now, time)?))
    }

    /// Takes an event of `subscribeServerConfig` and gives a `Turn`.
    pub fn config(&mut self, event: &str, now: f64, time: f64) -> Result<String, JsError> {
        write(&self.0.config(read(event)?, clock(now, time)?))
    }

    /// Takes what the server said to the `wire::Call` with this number, as JSON, and gives a
    /// `Turn`.
    pub fn answer(
        &mut self,
        number: u32,
        said: &str,
        now: f64,
        time: f64,
    ) -> Result<String, JsError> {
        write(&self.0.answer(number, said, clock(now, time)?))
    }

    /// Takes the `wire::Failure` of that call, and gives a `Turn`.
    pub fn failed(
        &mut self,
        number: u32,
        failure: &str,
        now: f64,
        time: f64,
    ) -> Result<String, JsError> {
        write(&self.0.failed(number, read(failure)?, clock(now, time)?))
    }

    /// Takes an item of the stream with this number, one of `Turn::streams`, and gives a `Turn`.
    pub fn streamed(
        &mut self,
        number: u32,
        item: &str,
        now: f64,
        time: f64,
    ) -> Result<String, JsError> {
        write(&self.0.streamed(number, item, clock(now, time)?)?)
    }

    /// Takes that the server ended that stream, and gives a `Turn`.
    pub fn ended(&mut self, number: u32, now: f64, time: f64) -> Result<String, JsError> {
        write(&self.0.ended(number, clock(now, time)?))
    }
}

fn clock(now: f64, time: f64) -> Result<Clock, JsError> {
    Ok(Clock {
        now: Duration::try_from_secs_f64(now / 1000.)?,
        time: Timestamp::from_millisecond(time as i64)?,
    })
}

fn read<T: DeserializeOwned>(text: &str) -> Result<T, JsError> {
    Ok(serde_json::from_str(text)?)
}

fn write<T: Serialize>(value: &T) -> Result<String, JsError> {
    Ok(serde_json::to_string(value)?)
}
