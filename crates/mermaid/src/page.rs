//! The one call a page makes, by wasm-bindgen. `scripts/build-web-mermaid` builds
//! the crate into a module of its own for it, which keeps nothing between calls.

use wasm_bindgen::prelude::*;

#[wasm_bindgen(start)]
fn start() {
    // A panic ends in a trap that says nothing of itself.
    std::panic::set_hook(Box::new(|panic| error(&panic.to_string())));
}

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console)]
    fn error(message: &str);
}

/// [`crate::render`], with the palette as the JSON text of a [`crate::Palette`].
///
/// A diagram that the renderer fails on ends in a trap here, as a browser's build
/// unwinds no panic. What the module holds is not to be trusted after one, so the
/// page then drops the worker it runs in (`web/src/mermaid/draw.ts`).
#[wasm_bindgen]
pub fn render(source: &str, palette: &str) -> Result<Option<String>, JsError> {
    Ok(crate::render(source, &serde_json::from_str(palette)?))
}
