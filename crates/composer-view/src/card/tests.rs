use tern_composer::dispatch::{DispatchMode, FollowUp};
use tern_l10n::Locale;
use tern_ui::look::Lucide;

use super::{Follow, SendButton, Sending};
use crate::text::text;

/// Something typed in an idle thread, ready to go.
fn typed() -> Sending {
    Sending {
        empty: false,
        working: false,
        resumes: false,
        editing: false,
        ready: true,
    }
}

fn button(sending: Sending, follow: Option<Follow>) -> SendButton {
    SendButton::for_message(sending, || follow, text(Locale::English))
}

#[test]
fn an_empty_composer_stops_the_run_goes_on_with_the_queue_or_rests() {
    let empty = || Sending {
        empty: true,
        ..typed()
    };
    let working = Sending {
        working: true,
        ..empty()
    };
    assert!(matches!(button(working, None), SendButton::Stop));
    let held = Sending {
        resumes: true,
        ..empty()
    };
    assert!(matches!(button(held, None), SendButton::Resume));
    // An edit emptied of its text has nothing to save.
    let emptied = Sending {
        editing: true,
        ..empty()
    };
    assert!(matches!(button(emptied, None), SendButton::Idle));
}

#[test]
fn text_saves_the_edit_waits_for_its_files_or_goes() {
    let edit = Sending {
        editing: true,
        ready: false,
        ..typed()
    };
    assert!(matches!(button(edit, None), SendButton::UpdateQueued));
    let preparing = Sending {
        ready: false,
        ..typed()
    };
    assert!(matches!(button(preparing, None), SendButton::Idle));
    assert!(matches!(
        button(typed(), None),
        SendButton::Send {
            icon: Lucide::ArrowUp,
            ..
        }
    ));
}

#[test]
fn during_a_run_the_button_says_what_a_click_does() {
    let t = text(Locale::English);
    let shows = |mode, alternate| {
        let sending = Sending {
            working: true,
            ..typed()
        };
        let follow = Follow {
            mode,
            alternate,
            shortcut: Some("⌘↩".into()),
        };
        match button(sending, Some(follow)) {
            SendButton::Send { icon, tooltip } => (icon == Lucide::ListPlus, tooltip.to_string()),
            _ => panic!("typed text goes"),
        }
    };
    let steer = (t.click_to_steer)(Some("⌘↩"));
    assert_eq!(
        shows(DispatchMode::Steer, Some(FollowUp::Queue)),
        (false, steer.clone())
    );
    // The modifier held flips the icon. The tooltip tells both ways already.
    assert_eq!(
        shows(DispatchMode::Queue, Some(FollowUp::Queue)),
        (true, steer)
    );
    assert_eq!(
        shows(DispatchMode::Queue, Some(FollowUp::Steer)),
        (true, (t.click_to_queue)(Some("⌘↩")))
    );
    assert_eq!(
        shows(DispatchMode::Queue, None),
        (true, t.follow_up_queue.to_owned())
    );
}
