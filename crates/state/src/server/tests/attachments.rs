//! The files of messages that the user opens, until their bytes come.

use tern_core::panel::owners::Owner;
use tern_protocol::ids::ThreadId;

use super::super::super::{OpeningFile, Reply};
use super::*;

fn opening(name: &str) -> OpeningFile {
    OpeningFile {
        name: name.into(),
        panel: Owner::Thread(ThreadId("a".into())),
    }
}

impl Window {
    /// Opens `attachment`, and says whether a server is asked for its bytes.
    fn open(&mut self, attachment: &str, name: &str) -> bool {
        let out = self.take(Input::OpenAttachment {
            attachment: attachment.into(),
            opening: opening(name),
        });
        match &out.requests[..] {
            [] => false,
            [Request::LoadAttachment { attachment: id, .. }] => {
                assert_eq!(id, attachment);
                true
            }
            _ => panic!("nothing else is asked for"),
        }
    }

    fn came(&mut self, attachment: &str) -> Option<OpeningFile> {
        let out = self.take(Input::AttachmentCame(attachment.into()));
        out.reply.map(|reply| {
            let Reply::Opening(opening) = reply else {
                panic!("{reply:?} is of something else");
            };
            opening
        })
    }
}

#[test]
fn a_file_opens_once_as_its_bytes_come_whichever_server_showed_meanwhile() {
    let mut window = Window::new();
    assert!(!window.open("one", "one.txt"), "there is no server to ask");
    assert_eq!(window.came("one"), None);

    window.follow(HOME, "token");
    window.follow(AWAY, "away");
    window.take(Input::ServerShown(key(HOME)));
    assert!(window.open("one", "one.txt"));
    assert!(window.open("two", "two.txt"));
    // The bytes of an image come the same way.
    assert_eq!(window.came("image"), None);
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(HOME)));
    assert_eq!(window.came("two"), Some(opening("two.txt")));
    assert_eq!(window.came("one"), Some(opening("one.txt")));
    assert_eq!(window.came("one"), None);

    // Clicked twice, it is sent twice and opens as it was clicked last.
    assert!(window.open("one", "one.txt"));
    assert!(window.open("one", "again.txt"));
    assert_eq!(window.came("one"), Some(opening("again.txt")));
    assert_eq!(window.came("one"), None);
}
