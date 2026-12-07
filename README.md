# tern

코딩 에이전트(Codex, Claude Code 등)를 다루는 Rust + [GPUI](https://gpui.rs) 데스크톱 클라이언트예요.

> tern은 [T3 Code](https://github.com/pingdotgg/t3code) 소스 코드를 기반으로 만든 **비공식** 파생 프로젝트예요. T3 Tools, Inc.와 제휴하거나 보증받거나 함께 관리하는 프로젝트가 아니에요.

## 상태

tern은 자체 Rust 서버에서 프로젝트와 대화를 저장해요. Codex와 Claude 같은 공급자는 현재 Node 브리지를 통해 실행해요. 기존 T3 Code 설치나 로컬 서버 페어링은 필요 없어요.

## 구조

[![tern 코드 지도](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)

블록 넓이는 코드 줄 수예요. 파일 블록 안의 가는 선 하나가 실제 코드 한 줄이에요. 들여쓰기와 길이도 그 줄 그대로예요. 오른쪽 아래는 그림을 그린 커밋과 날짜예요.

- 왼쪽은 데스크톱 앱이에요. 위에서부터 App(`crates/app`), Feature, 그 아래 Core와 Foundation이 있어요.
- Feature는 기능마다 로직, 뷰, 인터페이스 크레이트가 한 묶음이에요.
- 의존성은 아래로만 흘러요. 규칙은 `docs/crates.md`에 있고, CI가 `scripts/check-layers.py`로 검사해요.
- 오른쪽은 upstream 서버를 Rust로 옮기는 `crates/server`예요. 공급자 어댑터를 돌리는 Node 브리지(`bridge/`)도 함께 표시했어요.

그림은 `scripts/crate-map.py`가 만들어요. main에 머지될 때마다 CI가 다시 그려서 `crate-map` 브랜치에 올려요.

```text
UPSTREAM_REF   포팅 기준점인 opficdev/t3code 커밋 SHA
upstream/      기준점 커밋의 체크아웃 (gitignore, scripts/fetch-upstream.sh로 받음)
```

## 실행

Rust 버전은 `rust-toolchain.toml`을 따라요. 소스에서 설치본을 만들려면 브리지 빌드용 Node 26.13.1과 pnpm 12.14.0을 준비한 뒤 저장소 루트에서 실행하세요.

```sh
./scripts/fetch-upstream.sh
pnpm --dir upstream install --frozen-lockfile
```

### Linux 데스크톱

C/C++ 빌드 도구, Python 3, GPUI의 [Linux 라이브러리](scripts/ci-gpui-packages.sh)와 Vulkan 드라이버가 필요해요. KDE Wayland에서 아래 명령으로 사용자 계정에 설치한 뒤 앱 메뉴에서 **tern**을 선택하세요.

```sh
./scripts/install-linux.sh
```

`~/.local/bin/tern`으로도 실행할 수 있어요. 설치 스크립트는 클라이언트와 자체 서버, 브리지를 `~/.local/lib/tern`에 함께 배치해요. `current`가 현재 설치본을 가리켜요. 이전 설치본은 실행 중인 앱이 계속 사용할 수 있도록 보관해요. 디버그 빌드로 설치하려면 `--debug`를 붙이세요.

서버는 Linux에서 기본적으로 `~/.local/share/tern/server`에 대화를 저장해요. Node를 찾지 못하면 **설정 → 로컬 서버 → Node 경로**에서 지정하세요. 에이전트 대화에는 해당 공급자의 CLI와 로그인이 필요해요. [Linux 검증 및 남은 작업](docs/linux-porting-todo.md)

### macOS

Xcode와 Metal 셰이더 컴파일러가 필요해요. `./scripts/bundle-macos.sh`로 서버와 브리지가 포함된 `tern.app`을 만들어요.

두 플랫폼 모두 개발 중에는 `cargo build --locked -p tern -p tern-server`로 Rust 바이너리를 만들 수 있어요. 소스 브리지로 실행할 때는 설치한 upstream 경로를 `TERN_UPSTREAM_DIR`에 지정하세요.

## upstream 기준점

`UPSTREAM_REF`에 적힌 커밋이 "upstream의 어느 커밋까지 따라왔는지"를 나타내요. `./scripts/fetch-upstream.sh`는 그 커밋을 `upstream/`에 shallow로 받아요. `upstream/`은 gitignore돼 있어요.

upstream 변경을 반영할 때는 기준점을 올리는 커밋을 따로 만들어요.

```sh
./scripts/fetch-upstream.sh --bump
git commit -am "chore(upstream): bump to $(git -C upstream rev-parse --short HEAD)"
```

submodule을 쓰지 않는 이유는, upstream에 `.gitmodules` 항목이 없는 gitlink가 있어서 재귀 submodule clone이 실패하기 때문이에요.

## 기여 규칙

- `main`에는 PR로만 반영하고, 스쿼시 머지만 허용해요. PR 제목이 그대로 커밋 제목이 돼요.
- PR 제목은 upstream처럼 `fix(app): ...`, `feat(protocol): ...` 형식을 따라요.
- CI는 `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`를 돌려요.

## 라이선스

[MIT](LICENSE). upstream T3 Code의 저작권 표기를 함께 유지해요. T3 Code의 이름, 로고, 아이콘 같은 브랜드 자산은 쓰지 않아요([upstream TRADEMARK.md](https://github.com/pingdotgg/t3code/blob/main/TRADEMARK.md)).
