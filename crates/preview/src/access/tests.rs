use super::*;
use tokio::sync::mpsc::unbounded_channel;

#[test]
fn only_the_committed_origin_gets_an_answer_and_it_is_kept_per_permission() {
    let (events, mut rx) = unbounded_channel();
    let access = Access::default();
    let url = "https://example.test:443/path?secret";
    access.commit(url);
    let answers = Rc::new(RefCell::new(Vec::new()));
    let ask = |site, permission| {
        let replies = answers.clone();
        access.request(&events, site, permission, move |allow| {
            replies.borrow_mut().push(allow)
        });
    };
    for other in [
        "https://example.test:8443",
        "http://example.test",
        "about:blank",
        "file:///tmp/a",
        "https://example.test@other.test",
    ] {
        ask(other, Permission::Camera);
    }
    assert_eq!(*answers.borrow(), [false; 5]);
    assert!(rx.try_recv().is_err());
    answers.borrow_mut().clear();
    for (which, answer) in [(Permission::Camera, true), (Permission::Microphone, false)] {
        ask(url, which);
        let HostEvent::Question(q) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(q.site, "https://example.test");
        q.answer(answer).unwrap();
        q.answer(!answer).unwrap();
        ask("https://EXAMPLE.test/next", which);
        assert!(rx.try_recv().is_err());
    }
    assert_eq!(*answers.borrow(), [true, true, false, false]);
}

#[test]
fn leaving_reloading_closing_and_a_duplicate_decline_once_without_remembering() {
    let (events, mut rx) = unbounded_channel();
    let site = "https://localhost:8123";
    let access = Access::default();
    access.commit(site);
    let denied = Rc::new(Cell::new(0));
    let ask = |access: &Access| {
        let replies = denied.clone();
        access.request(&events, site, Permission::Location, move |allow| {
            assert!(!allow);
            replies.set(replies.get() + 1);
        });
    };
    ask(&access);
    ask(&access);
    assert_eq!(denied.get(), 1);
    let HostEvent::Question(first) = rx.try_recv().unwrap() else {
        panic!()
    };
    access.commit(site);
    first.answer(true).unwrap();
    assert_eq!(denied.get(), 2);
    ask(&access);
    let HostEvent::Question(second) = rx.try_recv().unwrap() else {
        panic!()
    };
    let mut pending = Pending::default();
    pending.show(second);
    assert!(!pending.answer(&first, true).unwrap());
    drop(access);
    assert!(pending.get().is_none());
    assert_eq!(denied.get(), 3);
}

#[test]
fn an_expired_question_or_a_closed_receiver_always_declines() {
    let (events, mut rx) = unbounded_channel();
    let access = Access::default();
    let site = "https://expired.test";
    access.commit(site);
    let replies = Rc::new(Cell::new(0));
    for _ in 0..2 {
        let answered = replies.clone();
        access.request(&events, site, Permission::ReadClipboard, move |yes| {
            assert!(!yes);
            answered.set(answered.get() + 1);
        });
        if let Ok(HostEvent::Question(mut question)) = rx.try_recv() {
            access.waiting.take();
            Rc::get_mut(&mut question).unwrap().deadline = Instant::now();
            question.answer(true).unwrap();
        }
        rx.close();
    }
    assert_eq!(replies.get(), 2);
}

#[test]
fn a_combined_request_never_overrides_a_refused_device() {
    let site = "https://combined.test";
    let access = Access::default();
    access.commit(site);
    let (events, mut rx) = unbounded_channel();
    access.request(&events, site, Permission::Camera, |yes| assert!(!yes));
    let HostEvent::Question(q) = rx.try_recv().unwrap() else {
        panic!()
    };
    q.answer(false).unwrap();
    access.request(&events, site, Permission::CameraAndMicrophone, |yes| {
        assert!(!yes)
    });
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_concurrent_tab_cannot_reverse_a_refusal_with_an_old_button() {
    let site = "https://two-tabs.test";
    let (events, mut rx) = unbounded_channel();
    let tabs = [Access::default(), Access::default()];
    for tab in &tabs {
        tab.commit(site);
        tab.request(&events, site, Permission::Microphone, |allow| {
            assert!(!allow)
        });
    }
    for answer in [false, true] {
        let HostEvent::Question(question) = rx.try_recv().unwrap() else {
            panic!()
        };
        question.answer(answer).unwrap();
    }
    assert_eq!(
        Permission::Microphone.remembered(site, &tabs[0].decisions),
        Some(false)
    );
}

#[test]
fn choices_survive_reopening_a_profile_but_not_removal_or_a_new_private_session() {
    let (send, mut events) = unbounded_channel();
    let site = "https://same.test";
    let named = Profile::Named([42; 16]);
    for profile in [Profile::Original, named, Profile::Incognito] {
        let tab = Access::new(profile);
        tab.commit(site);
        tab.request(&send, site, Permission::Location, |yes| assert!(yes));
        let HostEvent::Question(q) = events.try_recv().unwrap() else {
            panic!()
        };
        q.answer(true).unwrap();
        drop(tab);
        let reopened = Access::new(profile);
        reopened.commit(site);
        reopened.request(&send, site, Permission::Location, |yes| assert!(yes));
        assert!(events.try_recv().is_err());
        if profile != Profile::Original {
            reopened.request(&send, site, Permission::Camera, |yes| assert!(!yes));
            let HostEvent::Question(old) = events.try_recv().unwrap() else {
                panic!()
            };
            Decisions::forget(profile);
            assert!(!old.pending());
            old.answer(true).unwrap();
            assert!(
                Permission::Location
                    .remembered(site, &Access::new(profile).decisions)
                    .is_none()
            );
        }
    }
    assert_eq!(
        Permission::Location.remembered(site, &Access::default().decisions),
        Some(true)
    );
    let inline = Access::isolated();
    inline.commit(site);
    inline.request(&send, site, Permission::Location, |yes| assert!(!yes));
    assert!(events.try_recv().is_err());
}

#[test]
fn clearing_or_ending_private_trust_cannot_revoke_or_grant_another_profiles_leaf() {
    let (send, mut events) = unbounded_channel();
    let site = "https://same.test";
    let leaf = |tab: &Access| tab.leaf(site, Problem::Untrusted, "leaf".into()).unwrap();
    let original = Access::default();
    let private = Access::new(Profile::Incognito);
    let other = leaf(&original);
    private.certificate(&send, site, leaf(&original), |yes| assert!(!yes));
    assert!(events.try_recv().is_err());
    for _ in 0..2 {
        private.certificate(&send, site, leaf(&private), |yes| assert!(yes));
        let HostEvent::Question(q) = events.try_recv().unwrap() else {
            panic!()
        };
        q.answer(true).unwrap();
        assert!(leaf(&Access::new(Profile::Incognito)).trusted());
        private.decisions.clear_certificates().unwrap();
        assert!(!leaf(&private).trusted());
        assert!(other.matches(site));
    }
    let old = leaf(&private);
    old.save().unwrap();
    Decisions::forget(Profile::Incognito);
    let next = Access::new(Profile::Incognito);
    assert!(!old.trusted() && !leaf(&next).trusted());
    leaf(&next).save().unwrap();
    private.decisions.clear_certificates().unwrap();
    assert!(leaf(&next).trusted());
}
