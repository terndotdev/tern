"""Reads and writes a repository through GitHub's API, for the scripts the workflows run."""

import json
import urllib.request


def request(repository, token, path, **more):
    return urllib.request.Request(
        f"https://api.github.com/repos/{repository}/{path}",
        headers={
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {token}",
            "X-GitHub-Api-Version": "2022-11-28",
        },
        **more,
    )


def reader(repository, token, left=lambda: 10):
    """What gets an endpoint of the repository. `left` says how many seconds a request may
    wait for GitHub, and is asked again for each one."""

    def get(path):
        with urllib.request.urlopen(request(repository, token, path), timeout=left()) as response:
            return json.load(response)

    return get


def sender(repository, token):
    """What sends a body to an endpoint of the repository, and returns the answer."""

    def send(method, path, body):
        asked = request(repository, token, path, data=json.dumps(body).encode(), method=method)
        asked.add_header("Content-Type", "application/json")
        with urllib.request.urlopen(asked, timeout=30) as response:
            return json.load(response)

    return send
