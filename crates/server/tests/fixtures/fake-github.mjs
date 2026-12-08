// A GitHub Enterprise API for `own_source_control.rs`: GraphQL and REST over TLS on
// 127.0.0.1, answering from the pull requests below, so upstream's GitHub provider reads the
// same data in both servers without reaching GitHub. Every request is appended to the log.
//
// Upstream reads the API of `https://127.0.0.1/...` on port 443, which a test cannot listen on,
// so it also runs an HTTP proxy that tunnels every CONNECT to the API. Node processes started
// with `NODE_USE_ENV_PROXY=1` and `HTTPS_PROXY` pointing at it reach the API there, and nothing
// else: a tunnel to any other host meets this certificate and fails.
//
//   node fake-github.mjs <api port> <proxy port> <cert.pem> <key.pem> <log file>

import { appendFileSync } from "node:fs";
import { readFileSync } from "node:fs";
import { createServer as createHttpServer } from "node:http";
import { createServer } from "node:https";
import { connect } from "node:net";

const [, , port, proxyPort, certFile, keyFile, logFile] = process.argv;

const repository = { owner: "acme", name: "demo" };
const node = (fields) => ({
  baseRefName: "main",
  headRefOid: `${String(fields.number).repeat(40)}`.slice(0, 40),
  isDraft: false,
  mergedAt: null,
  closedAt: null,
  isCrossRepository: false,
  headRepository: { name: "demo", nameWithOwner: "acme/demo" },
  headRepositoryOwner: { __typename: "Organization", login: "acme" },
  url: `https://127.0.0.1/acme/demo/pull/${fields.number}`,
  ...fields,
});

/** By head branch, newest first. */
const pullRequests = [
  node({ number: 16, title: "Fork with a matching closed head", headRefName: "closed-head", state: "OPEN", isCrossRepository: true, headRepository: { name: "demo", nameWithOwner: "someone/demo" }, headRepositoryOwner: { __typename: "User", login: "someone" } }),
  node({ number: 15, title: "Closed repository head", headRefName: "closed-head", state: "CLOSED", closedAt: "2026-12-02T10:00:00Z" }),
  node({ number: 14, title: "Fork with a matching open head", headRefName: "shared-head", state: "OPEN", isCrossRepository: true, headRepository: { name: "demo", nameWithOwner: "someone/demo" }, headRepositoryOwner: { __typename: "User", login: "someone" } }),
  node({ number: 13, title: "Open repository head", headRefName: "shared-head", state: "OPEN" }),
  node({ number: 12, title: "Add the feature", headRefName: "feature", state: "OPEN", updatedAt: "2026-12-02T10:00:00Z" }),
  node({ number: 9, title: "An older try at the feature", headRefName: "feature", state: "CLOSED", closedAt: "2026-11-20T10:00:00Z", updatedAt: "2026-11-20T10:00:00Z" }),
  node({ number: 8, title: "Draft work", headRefName: "drafty", state: "OPEN", isDraft: true, updatedAt: "2026-12-01T09:00:00Z" }),
  node({ number: 5, title: "Shipped it", headRefName: "shipped", state: "MERGED", mergedAt: "2026-11-30T08:00:00Z", closedAt: "2026-11-30T08:00:00Z", updatedAt: "2026-11-30T08:00:00Z" }),
  node({ number: 4, title: "From a fork", headRefName: "feature", state: "OPEN", isCrossRepository: true, headRepository: { name: "demo", nameWithOwner: "someone/demo" }, headRepositoryOwner: { __typename: "User", login: "someone" }, updatedAt: "2026-12-02T11:00:00Z" }),
];

const byHead = (head, states, first) =>
  pullRequests
    .filter((pr) => pr.headRefName === head && (states == null || states.includes(pr.state)))
    .slice(0, first);

const log = (entry) => appendFileSync(logFile, `${JSON.stringify(entry)}\n`);

const json = (response, status, body) => {
  response.writeHead(status, { "content-type": "application/json" });
  response.end(JSON.stringify(body));
};

const run = (name, status, conclusion, extra = {}) => ({
  __typename: "CheckRun",
  name,
  status,
  conclusion,
  startedAt: "2026-12-02T10:01:00Z",
  completedAt: status === "COMPLETED" ? "2026-12-02T10:05:00Z" : null,
  detailsUrl: `https://127.0.0.1/acme/demo/actions/runs/1/${name}`,
  checkSuite: { workflowRun: { event: "pull_request", runNumber: 3, workflow: { id: "W1", name: "CI" } } },
  ...extra,
});

/** `PullRequestCore`, which a pull request's detail and checks read. */
const detail = (variables) => {
  const pr = pullRequests.find((candidate) => candidate.number === variables.number);
  if (pr === undefined) return { repository: { mergeCommitAllowed: true, squashMergeAllowed: true, rebaseMergeAllowed: true, autoMergeAllowed: false, viewerPermission: "WRITE", pullRequest: null } };
  const open = pr.state === "OPEN";
  return {
    repository: {
      mergeCommitAllowed: true,
      squashMergeAllowed: true,
      rebaseMergeAllowed: true,
      autoMergeAllowed: false,
      viewerPermission: "WRITE",
      pullRequest: {
        number: pr.number,
        title: pr.title,
        url: pr.url,
        body: "",
        state: pr.state,
        isDraft: pr.isDraft,
        mergeable: open ? "MERGEABLE" : "UNKNOWN",
        mergeStateStatus: open ? "UNSTABLE" : "UNKNOWN",
        reviewDecision: open ? "REVIEW_REQUIRED" : null,
        additions: 10,
        deletions: 2,
        changedFiles: 3,
        createdAt: "2026-12-01T10:00:00Z",
        updatedAt: pr.updatedAt,
        mergedAt: pr.mergedAt,
        mergeCommit: null,
        mergedBy: null,
        closedAt: pr.closedAt,
        headRefName: pr.headRefName,
        baseRefName: pr.baseRefName,
        headRefOid: pr.headRefOid,
        isCrossRepository: pr.isCrossRepository,
        maintainerCanModify: false,
        headRepositoryOwner: pr.headRepositoryOwner,
        headRepository: { nameWithOwner: pr.headRepository.nameWithOwner, viewerPermission: "WRITE" },
        headRef: { id: `REF${pr.number}` },
        author: { __typename: "User", login: "octo", avatarUrl: "https://127.0.0.1/octo.png", id: "U1", name: "Octo" },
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
                  contexts: {
                    nodes: [
                      run("build", "COMPLETED", "SUCCESS"),
                      run("test", "IN_PROGRESS", null),
                      run("lint", "COMPLETED", "FAILURE"),
                      {
                        __typename: "StatusContext",
                        context: "deploy/preview",
                        state: "PENDING",
                        targetUrl: null,
                        createdAt: "2026-12-02T10:02:00Z",
                        description: "Waiting",
                      },
                    ],
                    pageInfo: { hasNextPage: false, endCursor: null },
                  },
                },
              },
            },
          ],
        },
      },
    },
  };
};

const graphql = (body) => {
  const { query, variables = {} } = body;
  if (/^query PullRequestCore\b/.test(query)) return { data: detail(variables) };
  // `GraphQLResolver.aliased` repeats a query under one alias per lookup, its variables
  // prefixed the same way (`_0_repository: repository(owner: $_0_owner ...)`).
  const data = {};
  for (const [, alias, prefix] of query.matchAll(/(?:(\w+):)?repository\(owner:\$(\w*?)owner name:\$\w*?name\)/g)) {
    const key = alias ?? "repository";
    const at = (name) => variables[`${prefix}${name}`];
    if (at("owner") !== repository.owner || at("name") !== repository.name) {
      data[key] = null;
    } else if (at("head") !== undefined) {
      data[key] = { pullRequests: { nodes: byHead(at("head"), at("states"), at("first") ?? 100) } };
    } else if (at("number") !== undefined) {
      data[key] = { pullRequest: pullRequests.find((pr) => pr.number === at("number")) ?? null };
    } else {
      data[key] = null;
    }
  }
  return { data };
};

createServer({ cert: readFileSync(certFile), key: readFileSync(keyFile) }, (request, response) => {
  let text = "";
  request.on("data", (chunk) => (text += chunk));
  request.on("end", () => {
    const body = text.length > 0 ? JSON.parse(text) : null;
    log({ method: request.method, url: request.url, body });
    const headers = { "x-ratelimit-limit": "5000", "x-ratelimit-remaining": "4999" };
    for (const [name, value] of Object.entries(headers)) response.setHeader(name, value);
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
    log({ method: "CONNECT", url: request.url });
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
