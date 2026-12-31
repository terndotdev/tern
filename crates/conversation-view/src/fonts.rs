//! The fonts of the computer, which an SVG with text is drawn in: a diagram, or
//! an image such as a README's badges.
//!
//! The renderer reads them for the first text it draws, off the UI thread. It
//! looks into every font file that is installed, which is as slow as the disk
//! while they are not in memory. Whatever else comes to draw text would hold a
//! thread until that is done, and an answer or a file with as many diagrams as
//! the computer has threads would keep everything else that runs off the UI
//! thread waiting as well (#1858). So one of them has the fonts read, and the
//! others wait for it without a thread.

use std::sync::Arc;
use std::time::Instant;

use gpui_kit::{App, Global, Image, ImageFormat, SvgRenderer, SvgTextFont};
use tokio::sync::OnceCell;

/// Holds a value once the app's renderer has read the fonts.
#[derive(Default)]
struct Read(Arc<OnceCell<()>>);

impl Global for Read {}

/// The fonts, for one drawing to wait for. Wait off the UI thread: the first
/// that does reads them, on the thread it is on.
pub(crate) struct Fonts {
    read: Arc<OnceCell<()>>,
    renderer: SvgRenderer,
}

impl Fonts {
    pub fn new(cx: &mut App) -> Self {
        Self {
            read: cx.default_global::<Read>().0.clone(),
            renderer: cx.svg_renderer(),
        }
    }

    /// Ends once the fonts are read.
    pub async fn ready(self) {
        once(&self.read, || read_with(&self.renderer)).await;
    }

    /// Ends once `image` can be drawn, at once for one that needs no font.
    pub async fn ready_for(self, image: &Image) {
        if image.format == ImageFormat::Svg && has_text(&image.bytes) {
            self.ready().await;
        }
    }
}

fn has_text(svg: &[u8]) -> bool {
    const TEXT: &[u8] = b"<text";
    svg.windows(TEXT.len()).any(|part| part == TEXT)
}

async fn once(done: &OnceCell<()>, read: impl FnOnce()) {
    done.get_or_init(|| async { read() }).await;
}

/// Has `renderer` read the fonts, as it does for the first text it draws.
fn read_with(renderer: &SvgRenderer) {
    // The renderer does this too, but not apart from the rest.
    #[cfg(feature = "testing")]
    step("looking through the installed fonts", || {
        usvg::fontdb::Database::new().load_system_fonts()
    });
    let font = SvgTextFont {
        family: "sans-serif",
        size: 16.,
        weight: "normal",
        style: "normal",
    };
    // Only that it was measured matters. Where that fails, or without a font,
    // each drawing does what it did before.
    let _ = step("reading the fonts", || {
        renderer.measure_text_width("a", &font)
    });
}

/// Does `work`, a step of drawing a diagram. In a test's output it says when
/// the step starts and how long it took, so one that waits says for what.
pub(crate) fn step<T>(name: &str, work: impl FnOnce() -> T) -> T {
    if !cfg!(feature = "testing") {
        return work();
    }
    eprintln!("diagram: {name}");
    let start = Instant::now();
    let done = work();
    eprintln!("diagram: {name} took {:?}", start.elapsed());
    done
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::pin::pin;
    use std::sync::mpsc::channel;
    use std::task::{Context, Poll, Waker};
    use std::thread;

    use tokio::sync::OnceCell;

    use super::{has_text, once};

    // Twelve diagrams held twelve threads until the fonts were read.
    #[test]
    fn a_diagram_that_waits_for_the_fonts_holds_no_thread() {
        let fonts = &OnceCell::new();
        let (started, starts) = channel();
        let (finish, finishes) = channel::<()>();
        let mut cx = Context::from_waker(Waker::noop());
        let mut others: Vec<_> = (0..12)
            .map(|_| Box::pin(once(fonts, || panic!("the fonts are read once"))))
            .collect();
        thread::scope(|scope| {
            let reader = scope.spawn(move || {
                let read = move || {
                    started.send(()).unwrap();
                    finishes.recv().unwrap();
                };
                let mut cx = Context::from_waker(Waker::noop());
                pin!(once(fonts, read)).poll(&mut cx).is_ready()
            });
            starts.recv().unwrap();
            // Each gives its thread back at once.
            for other in &mut others {
                assert_eq!(other.as_mut().poll(&mut cx), Poll::Pending);
            }
            finish.send(()).unwrap();
            assert!(reader.join().unwrap());
        });
        for other in &mut others {
            assert_eq!(other.as_mut().poll(&mut cx), Poll::Ready(()));
        }
    }

    // The first is a diagram whose view went as it was drawn, or whose fonts
    // brought the renderer down.
    #[test]
    fn the_next_reads_the_fonts_when_the_first_does_not_come_to_an_end() {
        let mut cx = Context::from_waker(Waker::noop());
        let gone = OnceCell::new();
        let mut first = Box::pin(gone.get_or_init(pending::<()>));
        assert!(first.as_mut().poll(&mut cx).is_pending());
        let mut next = Box::pin(once(&gone, || ()));
        assert!(next.as_mut().poll(&mut cx).is_pending());
        drop(first);
        assert!(next.as_mut().poll(&mut cx).is_ready());

        let broken = OnceCell::new();
        let first = catch_unwind(AssertUnwindSafe(|| {
            let read = || panic!("a font the renderer cannot read");
            let _ = pin!(once(&broken, read)).poll(&mut cx);
        }));
        assert!(first.is_err());
        assert!(pin!(once(&broken, || ())).poll(&mut cx).is_ready());
    }

    #[test]
    fn only_an_image_with_text_waits_for_the_fonts() {
        assert!(has_text(b"<svg><g><text x='1'>build</text></g></svg>"));
        assert!(!has_text(
            b"<svg><title>build</title><path d='M0 0'/></svg>"
        ));
        assert!(!has_text(b"<te"));
    }
}
