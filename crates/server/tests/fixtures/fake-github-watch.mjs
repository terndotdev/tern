// A GitHub Enterprise API for `own_pull_request_watch.rs`: one pull request, acme/demo#12 on
// `https://127.0.0.1`, whose checks, comments and merge the harness changes between its steps,
// so upstream's GitHub provider reads the same pull request in both servers without reaching
// GitHub. Every request is appended to the log.
//
// As `fake-github.mjs` does, it runs an HTTP proxy that tunnels every CONNECT to the API, for
// Node processes started with `NODE_USE_ENV_PROXY=1` and `HTTPS_PROXY` pointing at it. A third,
// plain HTTP port takes the harness's changes: `POST /` with `{ "checks": "pending" | "failed" |
// "passed" }`, `{ "comment": "<body>" }` or `{ "merge": true }`.
//
//   node fake-github-watch.mjs <api port> <proxy port> <control port> <cert.pem> <key.pem> <log>

import { appendFileSync, readFileSync } from "node:fs";
import { createServer as createHttpServer } from "node:http";
import { createServer } from "node:https";
import { connect } from "node:net";

const [, , port, proxyPort, controlPort, certFile, keyFile, logFile] = process.argv;

const owner = "acme";
const name = "demo";
const url = "https://127.0.0.1/acme/demo/pull/12";
const author = { __typename: "User", login: "octo", avatarUrl: "https://127.0.0.1/octo.png", id: "U1", name: "Octo" };
const reviewer = { __typename: "User", login: "reviewer", avatarUrl: "https://127.0.0.1/reviewer.png", name: "Reviewer" };

/** What the harness changes. */
const pr = {
  state: "OPEN",
  checks: "pending",
  comments: [],
  hiddenReviewPage: false,
  updatedAt: "2026-12-02T10:00:00Z",
  mergedAt: null,
  closedAt: null,
  headRefOid: "1".repeat(40),
};

const log = (entry) => appendFileSync(logFile, `${JSON.stringify(entry)}\n`);

const json = (response, status, body) => {
  response.writeHead(status, { "content-type": "application/json" });
  response.end(JSON.stringify(body));
};

const checkRuns = () => {
  const [status, conclusion] =
    pr.checks === "pending"
      ? ["IN_PROGRESS", null]
      : pr.checks === "failed"
        ? ["COMPLETED", "FAILURE"]
        : ["COMPLETED", "SUCCESS"];
  return [
    {
      __typename: "CheckRun",
      name: "build",
      status,
      conclusion,
      startedAt: "2026-12-02T10:01:00Z",
      completedAt: status === "COMPLETED" ? "2026-12-02T10:05:00Z" : null,
      detailsUrl: "https://127.0.0.1/acme/demo/actions/runs/1/build",
      checkSuite: { workflowRun: { event: "pull_request", runNumber: 3, workflow: { id: "W1", name: "CI" } } },
    },
  ];
};

const rollupState = () =>
  pr.checks === "pending" ? "PENDING" : pr.checks === "failed" ? "FAILURE" : "SUCCESS";

const open = () => pr.state === "OPEN";

const summary = () => ({
  number: 12,
  title: "Add the feature",
  url,
  state: pr.state,
  isDraft: false,
  mergeable: open() ? "MERGEABLE" : "UNKNOWN",
  reviewDecision: open() ? "REVIEW_REQUIRED" : null,
  additions: 10,
  deletions: 2,
  changedFiles: 3,
  updatedAt: pr.updatedAt,
  mergedAt: pr.mergedAt,
  closedAt: pr.closedAt,
  headRefName: "feature",
  baseRefName: "main",
  author,
  latestReviews: { nodes: [] },
  commits: { nodes: [{ commit: { statusCheckRollup: { state: rollupState() } } }] },
});

/** `PullRequestCore`, which a pull request's detail and checks read. */
const detail = () => ({
  repository: {
    mergeCommitAllowed: true,
    squashMergeAllowed: true,
    rebaseMergeAllowed: true,
    autoMergeAllowed: false,
    viewerPermission: "WRITE",
    pullRequest: {
      number: 12,
      title: "Add the feature",
      url,
      body: "",
      state: pr.state,
      isDraft: false,
      mergeable: open() ? "MERGEABLE" : "UNKNOWN",
      mergeStateStatus: open() ? (pr.checks === "passed" ? "CLEAN" : "UNSTABLE") : "UNKNOWN",
      reviewDecision: open() ? "REVIEW_REQUIRED" : null,
      additions: 10,
      deletions: 2,
      changedFiles: 3,
      createdAt: "2026-12-01T10:00:00Z",
      updatedAt: pr.updatedAt,
      mergedAt: pr.mergedAt,
      mergeCommit: pr.state === "MERGED" ? { oid: "a".repeat(40) } : null,
      mergedBy: pr.state === "MERGED" ? author : null,
      closedAt: pr.closedAt,
      headRefName: "feature",
      baseRefName: "main",
      headRefOid: pr.headRefOid,
      isCrossRepository: false,
      maintainerCanModify: false,
      headRepositoryOwner: { __typename: "Organization", login: "acme" },
      headRepository: { nameWithOwner: "acme/demo", viewerPermission: "WRITE" },
      headRef: { id: "REF12" },
      author,
      autoMergeRequest: null,
      viewerCanUpdate: true,
      viewerDidAuthor: true,
      viewerCanUpdateBranch: false,
      baseRef: { compare: { behindBy: 0 } },
      reviewRequests: { nodes: [] },
      labels: { nodes: [] },
      commits: {
        nodes: [
          {
            commit: {
              statusCheckRollup: {
                contexts: { nodes: checkRuns(), pageInfo: { hasNextPage: false, endCursor: null } },
              },
            },
          },
        ],
      },
    },
  },
});

const comment = (entry) => ({
  id: entry.id,
  body: entry.body,
  createdAt: entry.createdAt,
  lastEditedAt: null,
  url: `${url}#issuecomment-${entry.id}`,
  isMinimized: false,
  author: reviewer,
});

/** `PullRequestActivity`: the conversation's comments and reviews, in one page. */
const activity = (variables) => ({
  repository: {
    pullRequest: {
      ...(variables.head ? { author, commits: { nodes: [] } } : {}),
      ...(variables.withComments
        ? { comments: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: pr.comments.map(comment) } }
        : {}),
      ...(variables.withReviews
        ? { reviews: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: [] } }
        : {}),
    },
  },
});

const hiddenFirstPage = {
  id: "hidden-first-page",
  path: "src/lib.rs",
  line: 7,
  diffSide: "RIGHT",
  comments: {
    totalCount: 11,
    pageInfo: { hasNextPage: true, endCursor: "review-tail" },
    nodes: Array.from({ length: 10 }, (_, index) => ({
      ...comment({ id: `hidden-${index}`, body: "Minimized", createdAt: pr.updatedAt }),
      isMinimized: true,
    })),
  },
};

const reviewThreads = () => ({
  viewer: { login: "octo" },
  repository: {
    pullRequest: {
      reviewThreads: {
        totalCount: pr.hiddenReviewPage ? 1 : 0,
        pageInfo: { hasNextPage: false, endCursor: null },
        nodes: pr.hiddenReviewPage ? [hiddenFirstPage] : [],
      },
      viewerCanUpdate: true,
      viewerDidAuthor: true,
      author,
      reactionGroups: [],
      comments: { nodes: pr.comments.map((entry) => ({ id: entry.id, lastEditedAt: null, author: reviewer, reactionGroups: [] })) },
      reviews: { nodes: [] },
      reviewRequests: { nodes: [] },
      latestReviews: { nodes: [] },
      reviewDismissals: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: [] },
      commits: { nodes: [] },
    },
  },
});

const reviewTail = () => ({
  repository: { pullRequest: { id: "PR12" } },
  node: {
    pullRequest: { id: "PR12" },
    comments: {
      pageInfo: { hasNextPage: false, endCursor: null },
      nodes: [comment({ id: "visible-reply", body: "A visible reply.", createdAt: pr.updatedAt })],
    },
  },
});

/** One aliased slice of a batched query, for the pull request it names. */
const slice = (operation) => {
  switch (operation) {
    case "PullRequestSummary":
      return { pullRequest: summary() };
    case "PullRequestStackMembership":
      return { pullRequest: { stack: null, stackEntry: null } };
    case "PullRequestStats":
      return { pullRequest: { additions: 10, deletions: 2 } };
    // No fingerprint: the watch plans its reads from the snapshots, the same on both sides.
    default:
      return { pullRequest: null };
  }
};

const graphql = (body) => {
  const { query, variables = {} } = body;
  const operation = /^\s*query (\w+)/.exec(query)?.[1];
  if (operation === "PullRequestCore") return { data: detail() };
  if (operation === "PullRequestActivity") return { data: activity(variables) };
  if (operation === "ReviewThreads") return { data: reviewThreads() };
  if (operation === "ReviewThreadComments" && variables.threadId === hiddenFirstPage.id && variables.after === "review-tail") {
    return { data: reviewTail() };
  }
  if (operation === "RoutingIdentityViewer") return { data: { viewer: { login: "octo" } } };
  // `GraphQLResolver.aliased` repeats a query under one alias per lookup, its variables
  // prefixed the same way (`_0_repository: repository(owner: $_0_owner ...)`).
  const data = {};
  for (const [, alias, prefix] of query.matchAll(/(?:(\w+):)?repository\(owner:\s*\$(\w*?)owner,?\s*name:\s*\$\w*?name\)/g)) {
    const key = alias ?? "repository";
    const at = (field) => variables[`${prefix}${field}`];
    data[key] =
      at("owner") === owner && at("name") === name && at("number") === 12 ? slice(operation) : null;
  }
  return { data };
};

createServer({ cert: readFileSync(certFile), key: readFileSync(keyFile) }, (request, response) => {
  let text = "";
  request.on("data", (chunk) => (text += chunk));
  request.on("end", () => {
    const body = text.length > 0 ? JSON.parse(text) : null;
    log({ method: request.method, url: request.url, operation: body?.query ? /^\s*query (\w+)/.exec(body.query)?.[1] : undefined });
    const headers = { "x-ratelimit-limit": "5000", "x-ratelimit-remaining": "4999" };
    for (const [header, value] of Object.entries(headers)) response.setHeader(header, value);
    if (request.method === "POST" && request.url === "/api/graphql") {
      return json(response, 200, graphql(body));
    }
    if (request.url === "/api/v3/user") return json(response, 200, { id: 1, login: "octo" });
    if (request.url.startsWith("/api/v3/repos/acme/demo/actions/runs?")) {
      return json(response, 200, { total_count: 0, workflow_runs: [] });
    }
    return json(response, 404, { message: "Not Found" });
  });
}).listen(Number(port), "127.0.0.1", () => process.stderr.write(`fake GitHub on ${port}\n`));

createHttpServer((_request, response) => {
  response.writeHead(405);
  response.end();
})
  .on("connect", (request, client, head) => {
    const api = connect(Number(port), "127.0.0.1", () => {
      client.write("HTTP/1.1 200 Connection Established\r\n\r\n");
      api.write(head);
      api.pipe(client);
      client.pipe(api);
    });
    api.on("error", () => client.destroy());
    client.on("error", () => api.destroy());
  })
  .listen(Number(proxyPort), "127.0.0.1");

createHttpServer((request, response) => {
  let text = "";
  request.on("data", (chunk) => (text += chunk));
  request.on("end", () => {
    const change = JSON.parse(text);
    const now = new Date().toISOString();
    if (change.checks !== undefined) pr.checks = change.checks;
    if (change.hiddenReviewPage) pr.hiddenReviewPage = true;
    if (change.comment !== undefined) {
      pr.comments.push({ id: `C${pr.comments.length + 1}`, body: change.comment, createdAt: now });
    }
    if (change.merge === true) {
      pr.state = "MERGED";
      pr.mergedAt = now;
      pr.closedAt = now;
    }
    pr.updatedAt = now;
    log({ control: change });
    json(response, 200, pr);
  });
}).listen(Number(controlPort), "127.0.0.1");
