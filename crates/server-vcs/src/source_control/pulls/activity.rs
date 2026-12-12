//! Conversation reads for the PR watch. Page issue comments, reviews and
//! review threads independently so one long conversation cannot hide another.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::super::github::{Authorized, Error};
use super::super::repository::{Reads, Repository};
use super::detail::{actor, rows, text};

const MAX_PAGES: usize = 20;

const ACTIVITY: &str = "query PullRequestActivity($owner:String!,$name:String!,$number:Int!,$head:Boolean!,
    $withComments:Boolean!,$commentsAfter:String,$withReviews:Boolean!,$reviewsAfter:String) {
    viewer{login} repository(owner:$owner name:$name){pullRequest(number:$number){
        author @include(if:$head){...Actor}
        commits(last:100) @include(if:$head){nodes{commit{
            oid messageHeadline committedDate authors(first:10){nodes{name email user{login}}}
            additions deletions changedFilesIfAvailable
        }}}
        comments(first:100 after:$commentsAfter) @include(if:$withComments){
            pageInfo{hasNextPage endCursor} nodes{id body createdAt lastEditedAt url isMinimized author{...Actor} ...Reactions}
        }
        reviews(first:100 after:$reviewsAfter) @include(if:$withReviews){
            pageInfo{hasNextPage endCursor} nodes{id body state submittedAt lastEditedAt url isMinimized author{...Actor} ...Reactions}
        }
    }}
}
fragment Actor on Actor { __typename login avatarUrl ... on User{name} }";

const COMMENTS: &str = "fragment ThreadComment on PullRequestReviewComment {
    id author{__typename login avatarUrl} body createdAt lastEditedAt url isMinimized
    pullRequestReview{url} ...Reactions
}";

const REACTIONS: &str = "fragment Reactions on Reactable {
    reactionGroups{content viewerHasReacted reactors(first:10){totalCount nodes{
        ... on User{login} ... on Bot{login} ... on Organization{login} ... on Mannequin{login}
    }}}
}";

const THREADS: &str = "fragment Threads on PullRequestReviewThreadConnection {
    totalCount pageInfo{hasNextPage endCursor}
    nodes{id isResolved isOutdated path line diffSide comments(first:10){
        totalCount pageInfo{hasNextPage endCursor} nodes{...ThreadComment}
    }}
}";

impl Reads {
    pub(super) async fn activity(&self, repo: &Repository, number: u64) -> Result<Value, Error> {
        let credential = self.client.authorize(&repo.host).await?;
        let (conversation, threads) = tokio::join!(
            conversation(&credential, repo, number),
            review_threads(&credential, repo, number),
        );
        let mut activity = conversation?;
        let mut review_threads = Vec::new();
        let mut reviewers = Vec::new();
        let mut reactions = Vec::new();
        let mut threads_truncated = true;
        match threads {
            Ok(threads) => {
                for comment in &mut activity.remarks {
                    if comment["reviewState"] == "DISMISSED"
                        && text(comment, "body").is_none()
                        && let Some(message) =
                            text(comment, "id").and_then(|id| threads.dismissals.get(id))
                    {
                        comment["body"] = json!(message);
                    }
                }
                activity.remarks.extend(threads.remarks);
                review_threads = threads.entries;
                reviewers = threads.reviewers;
                reactions = threads.reactions;
                threads_truncated = threads.truncated;
            }
            Err(error @ Error::RateLimit { .. }) => return Err(error),
            Err(_) => {}
        }
        activity
            .remarks
            .sort_by(|left, right| text(left, "createdAt").cmp(&text(right, "createdAt")));
        let hidden_tails = review_threads.iter().fold(0, |count, thread| {
            let loaded = thread["comments"].as_array().map_or(0, Vec::len) as u64;
            count
                + thread["commentCount"]
                    .as_u64()
                    .unwrap_or_default()
                    .saturating_sub(loaded)
        });
        Ok(json!({
            "author": activity.author, "commits": activity.commits, "comments": activity.remarks,
            "reviewThreads": review_threads, "reviewThreadsTruncated": threads_truncated,
            "commentCount": hidden_tails + activity.remarks.len() as u64,
            "commentsTruncated": activity.truncated || threads_truncated || hidden_tails != 0,
            "reviewers": reviewers, "reactions": reactions,
        }))
    }

    pub(super) async fn thread_comments(
        &self,
        repo: &Repository,
        number: u64,
        input: &Value,
    ) -> Result<Value, Error> {
        let thread = text(input, "threadId").ok_or(Error::InvalidRequest)?;
        let query = format!(
            "query ReviewThreadComments($owner:String!,$name:String!,$number:Int!,$threadId:ID!,$after:String) {{
                viewer{{login}} repository(owner:$owner name:$name){{pullRequest(number:$number){{id}}}}
                node(id:$threadId){{... on PullRequestReviewThread{{
                    pullRequest{{id}} comments(first:100 after:$after){{pageInfo{{hasNextPage endCursor}} nodes{{...ThreadComment}}}}
                }}}}
            }} {COMMENTS} {REACTIONS}"
        );
        let response = self
            .client
            .graphql(
                &repo.host,
                &query,
                json!({
                    "owner": repo.owner, "name": repo.name, "number": number,
                    "threadId": thread, "after": text(input, "cursor"),
                }),
            )
            .await?;
        let data = &response.body["data"];
        let requested_pr = text(&data["repository"]["pullRequest"], "id").ok_or(Error::NotFound)?;
        if text(&data["node"]["pullRequest"], "id") != Some(requested_pr) {
            return Err(Error::NotFound);
        }
        let page = &data["node"]["comments"];
        let loaded = rows(page).count();
        let viewer = text(&data["viewer"], "login");
        let comments = rows(page)
            .filter_map(|comment| thread_comment(comment, viewer))
            .collect::<Vec<_>>();
        Ok(json!({
            "hiddenCount": loaded - comments.len(), "comments": comments, "nextCursor": next_cursor(page)?,
        }))
    }
}

struct Conversation {
    author: Value,
    commits: Vec<Value>,
    remarks: Vec<Value>,
    truncated: bool,
}

async fn conversation(
    credential: &Authorized<'_>,
    repo: &Repository,
    number: u64,
) -> Result<Conversation, Error> {
    let mut out = Conversation {
        author: Value::Null,
        commits: Vec::new(),
        remarks: Vec::new(),
        truncated: true,
    };
    let mut comments_after = None;
    let mut reviews_after = None;
    let query = format!("{ACTIVITY} {REACTIONS}");
    for page in 0..MAX_PAGES {
        let first = page == 0;
        let response = credential.graphql(&query, json!({
            "owner": repo.owner, "name": repo.name, "number": number, "head": first,
            "withComments": first || comments_after.is_some(), "commentsAfter": comments_after,
            "withReviews": first || reviews_after.is_some(), "reviewsAfter": reviews_after,
        })).await?;
        let data = &response.body["data"];
        let row = &data["repository"]["pullRequest"];
        let viewer = text(&data["viewer"], "login");
        if row.is_null() {
            return Err(Error::NotFound);
        }
        if first {
            out.author = actor(&row["author"]);
            out.commits
                .extend(rows(&row["commits"]).filter_map(|row| commit(&row["commit"])));
        }
        out.remarks
            .extend(rows(&row["comments"]).filter_map(|row| remark(row, false, viewer)));
        out.remarks
            .extend(rows(&row["reviews"]).filter_map(|row| remark(row, true, viewer)));
        comments_after = page_cursor(&row["comments"], comments_after)?;
        reviews_after = page_cursor(&row["reviews"], reviews_after)?;
        if comments_after.is_none() && reviews_after.is_none() {
            out.truncated = false;
            break;
        }
    }
    Ok(out)
}

struct ReviewThreads {
    entries: Vec<Value>,
    remarks: Vec<Value>,
    truncated: bool,
    reviewers: Vec<Value>,
    reactions: Vec<Value>,
    dismissals: HashMap<String, String>,
}

async fn review_threads(
    credential: &Authorized<'_>,
    repo: &Repository,
    number: u64,
) -> Result<ReviewThreads, Error> {
    let first = format!(
        "query ReviewThreads($owner:String!,$name:String!,$number:Int!) {{
            viewer{{login}} repository(owner:$owner name:$name){{pullRequest(number:$number){{
                reviewThreads(first:100){{...Threads}} ...Reactions
                reviewRequests(first:20){{nodes{{requestedReviewer{{
                    __typename ... on User{{login name avatarUrl}} ... on Bot{{login avatarUrl}}
                    ... on Team{{combinedSlug teamName:name teamAvatarUrl:avatarUrl}}
                }}}}}}
                latestReviews(first:50){{nodes{{isMinimized author{{__typename login avatarUrl ... on User{{name}}}}}}}}
                reviewDismissals:timelineItems(first:100 itemTypes:[REVIEW_DISMISSED_EVENT]){{
                    nodes{{... on ReviewDismissedEvent{{dismissalMessage review{{id}}}}}}
                }}
            }}}}
        }} {THREADS} {COMMENTS} {REACTIONS}"
    );
    let next = format!(
        "query ReviewThreadPages($owner:String!,$name:String!,$number:Int!,$after:String!) {{
            viewer{{login}} repository(owner:$owner name:$name){{pullRequest(number:$number){{reviewThreads(first:100 after:$after){{...Threads}}}}}}
        }} {THREADS} {COMMENTS} {REACTIONS}"
    );
    let mut out = ReviewThreads {
        entries: Vec::new(),
        remarks: Vec::new(),
        truncated: true,
        reviewers: Vec::new(),
        reactions: Vec::new(),
        dismissals: HashMap::new(),
    };
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let response = credential
            .graphql(
                if cursor.is_none() { &first } else { &next },
                json!({"owner": repo.owner, "name": repo.name, "number": number, "after": cursor}),
            )
            .await?;
        let data = &response.body["data"];
        let pr = &data["repository"]["pullRequest"];
        let viewer = text(&data["viewer"], "login");
        let connection = &pr["reviewThreads"];
        if !connection.is_object() {
            return Err(Error::InvalidJson);
        }
        if cursor.is_none() {
            out.reviewers = reviewers(pr);
            out.reactions = reactions(pr, viewer);
            out.dismissals = rows(&pr["reviewDismissals"])
                .filter_map(|event| {
                    Some((
                        text(&event["review"], "id")?.to_owned(),
                        text(event, "dismissalMessage")?.to_owned(),
                    ))
                })
                .collect();
        }
        for row in rows(connection) {
            if let Some((entry, remarks)) = review_thread(row, viewer)? {
                out.remarks.extend(remarks);
                out.entries.push(entry);
            }
        }
        cursor = page_cursor(connection, cursor)?;
        if cursor.is_none() {
            out.truncated = false;
            break;
        }
    }
    Ok(out)
}

/// A review thread's entry and its comments as remarks, or `None` for a thread without a path or
/// id, or with nothing to show. A thread whose first page is all minimized still has an entry
/// when more comments follow, so the watch can read them from its cursor.
fn review_thread(row: &Value, viewer: Option<&str>) -> Result<Option<(Value, Vec<Value>)>, Error> {
    let Some(path) = text(row, "path") else {
        return Ok(None);
    };
    let Some(id) = text(row, "id") else {
        return Ok(None);
    };
    let page = &row["comments"];
    let loaded = rows(page).count() as u64;
    let comments = rows(page)
        .filter_map(|comment| thread_comment(comment, viewer))
        .collect::<Vec<_>>();
    let next_comments_cursor = next_cursor(page)?;
    if comments.is_empty() && next_comments_cursor.is_none() {
        return Ok(None);
    }
    let count = page["totalCount"]
        .as_u64()
        .unwrap_or(loaded)
        .saturating_sub(loaded - comments.len() as u64);
    let remarks = comments
        .iter()
        .map(|comment| {
            let mut remark = comment.clone();
            remark["path"] = json!(path);
            remark["kind"] = json!("review-comment");
            remark["reviewState"] = Value::Null;
            remark
        })
        .collect();
    let entry = json!({
        "id": id, "path": path, "line": row["line"].as_u64().filter(|line| *line > 0),
        "side": if row["diffSide"] == "LEFT" { "left" } else { "right" },
        "isResolved": row["isResolved"] == true, "isOutdated": row["isOutdated"] == true,
        "comments": comments, "commentCount": count, "nextCommentsCursor": next_comments_cursor,
    });
    Ok(Some((entry, remarks)))
}

fn thread_comment(row: &Value, viewer: Option<&str>) -> Option<Value> {
    let mut result = comment(row, "createdAt")?;
    result["reactions"] = json!(reactions(row, viewer));
    if let Some(url) = text(&row["pullRequestReview"], "url") {
        result["reviewUrl"] = json!(url);
    }
    Some(result)
}

fn remark(row: &Value, review: bool, viewer: Option<&str>) -> Option<Value> {
    let mut result = comment(row, if review { "submittedAt" } else { "createdAt" })?;
    let state = review.then(|| text(row, "state")).flatten();
    if review
        && text(row, "body").is_none()
        && !matches!(state, Some("APPROVED" | "CHANGES_REQUESTED" | "DISMISSED"))
    {
        return None;
    }
    result["kind"] = json!(if review { "review" } else { "issue-comment" });
    result["reviewState"] = json!(state);
    result["path"] = Value::Null;
    result["reactions"] = json!(reactions(row, viewer));
    Some(result)
}

fn comment(row: &Value, time: &str) -> Option<Value> {
    if row["isMinimized"] == true {
        return None;
    }
    Some(json!({
        "id": text(row, "id")?, "author": actor(&row["author"]), "body": row["body"].as_str().unwrap_or(""),
        "createdAt": text(row, time)?, "editedAt": text(row, "lastEditedAt"), "url": text(row, "url"),
    }))
}

fn next_cursor(connection: &Value) -> Result<Option<String>, Error> {
    if connection["pageInfo"]["hasNextPage"] != true {
        return Ok(None);
    }
    let cursor = text(&connection["pageInfo"], "endCursor").ok_or(Error::InvalidJson)?;
    Ok(Some(cursor.to_owned()))
}

fn page_cursor(connection: &Value, previous: Option<String>) -> Result<Option<String>, Error> {
    let next = next_cursor(connection)?;
    if next.is_some() && next == previous {
        return Err(Error::InvalidJson);
    }
    Ok(next)
}

fn commit(row: &Value) -> Option<Value> {
    let authors = rows(&row["authors"]).filter_map(|author| Some(json!({
        "login": text(&author["user"], "login").or_else(|| text(author, "name")).or_else(|| text(author, "email"))?,
        "name": text(author, "name"), "avatarUrl": null,
    }))).collect::<Vec<_>>();
    let mut commit = json!({
        "oid": text(row, "oid")?, "messageHeadline": row["messageHeadline"],
        "committedDate": text(row, "committedDate")?, "authors": authors,
    });
    for (name, source) in [
        ("additions", "additions"),
        ("deletions", "deletions"),
        ("changedFiles", "changedFilesIfAvailable"),
    ] {
        if let Some(number) = row[source].as_u64() {
            commit[name] = json!(number);
        }
    }
    Some(commit)
}

fn reviewers(pr: &Value) -> Vec<Value> {
    let requests = rows(&pr["reviewRequests"]).map(|row| &row["requestedReviewer"]);
    let reviews = rows(&pr["latestReviews"])
        .filter(|row| row["isMinimized"] != true)
        .map(|row| &row["author"]);
    let mut seen = HashSet::new();
    requests.chain(reviews).map(|row| {
        if row["__typename"] == "Team" {
            json!({"login": text(row, "combinedSlug"), "name": text(row, "teamName"), "avatarUrl": text(row, "teamAvatarUrl")})
        } else {
            actor(row)
        }
    }).filter(|actor| text(actor, "login").is_some_and(|login| seen.insert(login.to_owned()))).collect()
}

fn reactions(row: &Value, viewer: Option<&str>) -> Vec<Value> {
    row["reactionGroups"].as_array().into_iter().flatten().filter_map(|group| {
        let content = match text(group, "content")? {
            "THUMBS_UP" => "thumbs-up",
            "THUMBS_DOWN" => "thumbs-down",
            "LAUGH" => "laugh",
            "HOORAY" => "hooray",
            "CONFUSED" => "confused",
            "HEART" => "heart",
            "ROCKET" => "rocket",
            "EYES" => "eyes",
            _ => return None,
        };
        let reactors = &group["reactors"];
        let logins = rows(reactors).filter_map(|node| text(node, "login")).collect::<Vec<_>>();
        let count = reactors["totalCount"].as_u64().unwrap_or(0).max(logins.len() as u64);
        let actors = logins.into_iter().filter(|login| !viewer.is_some_and(|viewer| login.eq_ignore_ascii_case(viewer))).collect::<Vec<_>>();
        (count > 0).then(|| json!({"content": content, "count": count, "actors": actors, "viewerHasReacted": group["viewerHasReacted"] == true}))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(nodes: Vec<Value>, total: u64, next: Option<&str>) -> Value {
        json!({
            "id": "thread", "path": "src/lib.rs", "line": 7, "diffSide": "RIGHT",
            "comments": {
                "totalCount": total,
                "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
                "nodes": nodes,
            },
        })
    }

    fn comment(id: &str, minimized: bool) -> Value {
        json!({
            "id": id, "body": "A remark.", "createdAt": "2026-12-01T00:00:00Z",
            "isMinimized": minimized, "author": { "__typename": "User", "login": "octo" },
            "reactionGroups": [],
        })
    }

    #[test]
    fn a_thread_whose_first_page_is_all_minimized_keeps_its_cursor() {
        let hidden = (0..10).map(|index| comment(&format!("hidden-{index}"), true));
        let row = thread(hidden.collect(), 11, Some("review-tail"));
        let (entry, remarks) = review_thread(&row, None).unwrap().unwrap();
        assert_eq!(entry["comments"], json!([]));
        assert_eq!(entry["commentCount"], 1);
        assert_eq!(entry["nextCommentsCursor"], "review-tail");
        assert!(remarks.is_empty());
    }

    #[test]
    fn a_thread_with_only_minimized_comments_and_no_more_pages_is_left_out() {
        let row = thread(vec![comment("hidden", true)], 1, None);
        assert!(review_thread(&row, None).unwrap().is_none());
    }

    #[test]
    fn a_visible_comment_counts_and_becomes_a_remark_on_its_path() {
        let row = thread(
            vec![comment("hidden", true), comment("shown", false)],
            2,
            None,
        );
        let (entry, remarks) = review_thread(&row, None).unwrap().unwrap();
        assert_eq!(entry["commentCount"], 1);
        assert_eq!(entry["nextCommentsCursor"], Value::Null);
        assert_eq!(remarks.len(), 1);
        assert_eq!(remarks[0]["id"], "shown");
        assert_eq!(remarks[0]["path"], "src/lib.rs");
        assert_eq!(remarks[0]["kind"], "review-comment");
    }
}
