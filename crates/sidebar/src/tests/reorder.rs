use super::*;

fn sample() -> Shell {
    shell(
        vec![
            project("one", "One", json!({})),
            project("two", "Two", json!({})),
        ],
        vec![
            thread(
                "a",
                "one",
                json!({"createdAt": at(1), "latestUserAuthoredMessageAt": at(9)}),
            ),
            thread("b", "one", json!({"createdAt": at(3)})),
            thread("c", "one", json!({"createdAt": at(2)})),
            thread("other", "two", json!({})),
            thread("pin", "one", json!({"pinnedAt": at(4)})),
        ],
    )
}

fn order(shell: &Shell, view: &View) -> Vec<String> {
    shell
        .sidebar(view)
        .threads()
        .map(|id| id.0.clone())
        .collect()
}

fn place(shell: &Shell, fixture: &mut Fixture, source: &str, target: &str, after: bool) -> bool {
    let listing = shell.sidebar(&fixture.view());
    let key = groups::group_key(&shell.projects[0], &fixture.settings);
    fixture.settings.move_thread(
        "one",
        &listing,
        &key,
        &ThreadId(source.into()),
        &ThreadId(target.into()),
        after,
    )
}

#[test]
fn moving_up_down_and_between_keeps_the_pin_and_other_group_in_place() {
    let shell = sample();
    let mut fixture = Fixture::default();
    let expected = |a: &str, b: &str, c: &str| ["pin", a, b, c, "other"].map(str::to_owned);
    assert_eq!(order(&shell, &fixture.view()), expected("a", "b", "c"));
    assert!(place(&shell, &mut fixture, "c", "a", false));
    assert_eq!(order(&shell, &fixture.view()), expected("c", "a", "b"));
    assert!(place(&shell, &mut fixture, "c", "b", true));
    assert_eq!(order(&shell, &fixture.view()), expected("a", "b", "c"));
    assert!(place(&shell, &mut fixture, "a", "b", true));
    assert_eq!(order(&shell, &fixture.view()), expected("b", "a", "c"));
    assert_eq!(
        shell
            .sidebar(&fixture.view())
            .step(Some(&ThreadId("b".into())), 1),
        Some(ThreadId("a".into()))
    );
}

#[test]
fn a_no_op_or_a_drop_outside_the_group_keeps_automatic_sorting() {
    let mut shell = sample();
    let mut fixture = Fixture::default();
    for (source, target, after) in [
        ("b", "b", true),
        ("a", "b", false),
        ("c", "b", true),
        ("a", "other", true),
        ("other", "b", false),
        ("pin", "a", false),
        ("b", "pin", true),
        ("gone", "a", true),
    ] {
        assert!(!place(&shell, &mut fixture, source, target, after));
    }
    // A thread pinned during a drag is no longer eligible at drop time.
    shell.threads[2].pinned_at = Some(at(5));
    assert!(!place(&shell, &mut fixture, "c", "a", false));
    assert_eq!(fixture.settings, SidebarSettings::default());
}

#[test]
fn refresh_and_settings_reload_keep_the_order_per_server_and_allow_both_time_sorts() {
    let mut shell = sample();
    let mut fixture = Fixture::default();
    assert!(place(&shell, &mut fixture, "c", "a", false));
    let mut stored = serde_json::Map::new();
    fixture.settings.write(&mut stored);
    fixture.settings = SidebarSettings::read(&stored);
    shell.threads.reverse();
    shell
        .threads
        .iter_mut()
        .find(|row| row.id.0 == "b")
        .unwrap()
        .latest_user_authored_message_at = Some(at(10));
    let arranged = ["pin", "c", "a", "b", "other"];
    assert_eq!(order(&shell, &fixture.view()), arranged);
    let latest = ["pin", "b", "a", "c", "other"];
    assert_eq!(
        order(
            &shell,
            &View {
                origin: "second",
                ..fixture.view()
            }
        ),
        latest
    );
    fixture.settings.manual_thread_order = false;
    assert_eq!(order(&shell, &fixture.view()), latest);
    fixture.settings.thread_sort = ThreadSort::CreatedAt;
    assert_eq!(
        order(&shell, &fixture.view()),
        ["pin", "b", "c", "a", "other"]
    );
    fixture.settings.manual_thread_order = true;
    shell
        .threads
        .push(thread("new", "one", json!({"createdAt": at(11)})));
    assert_eq!(
        order(&shell, &fixture.view()),
        ["pin", "new", "c", "a", "b", "other"]
    );
    fixture.query = "a".into();
    assert_eq!(order(&shell, &fixture.view()), ["a"]);
    fixture.query.clear();
    shell.threads.retain(|row| row.id.0 != "new");
    assert_eq!(order(&shell, &fixture.view()), arranged);
}
