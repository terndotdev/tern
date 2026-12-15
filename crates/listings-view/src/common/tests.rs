use tern_protocol::pull_request_list::PullRequestActor;

use super::{actor_label, assignee_logins};

fn actor(login: &str, name: Option<&str>) -> PullRequestActor {
    PullRequestActor {
        login: login.to_owned(),
        name: name.map(str::to_owned),
        avatar_url: None,
    }
}

#[test]
fn a_tooltip_names_the_person_with_their_login() {
    let mona = actor("octocat", Some("Mona Lisa"));
    assert_eq!(actor_label(Some(&mona)), "Mona Lisa (@octocat)");
}

#[test]
fn a_missing_or_repeated_name_leaves_the_login_alone() {
    for name in [None, Some(""), Some("  "), Some("octocat")] {
        assert_eq!(actor_label(Some(&actor("octocat", name))), "octocat");
    }
}

#[test]
fn a_deleted_author_is_the_ghost() {
    assert_eq!(actor_label(None), "ghost");
}

#[test]
fn a_row_names_the_assignees_it_pictures_and_counts_the_rest() {
    let people: Vec<_> = ["octocat", "dana", "lee", "sam", "kim"]
        .iter()
        .map(|login| actor(login, None))
        .collect();
    assert_eq!(assignee_logins(&people[..1]), ("octocat".to_owned(), 0));
    assert_eq!(
        assignee_logins(&people[..3]),
        ("octocat, dana, lee".to_owned(), 0)
    );
    assert_eq!(
        assignee_logins(&people),
        ("octocat, dana, lee".to_owned(), 2)
    );
}
