# tern

코딩 에이전트(Codex, Claude Code 등)를 다루는 Rust + [GPUI](https://gpui.rs) 데스크톱 클라이언트예요.

> tern은 [T3 Code](https://github.com/pingdotgg/t3code) 소스 코드를 기반으로 만든 **비공식** 파생 프로젝트예요. T3 Tools, Inc.와 제휴하거나 보증받거나 함께 관리하는 프로젝트가 아니에요.

## 상태

초기 골격 단계예요. 다음 순서로 진행해요.

1. GPUI 클라이언트가 upstream Node 서버에 붙어서, 스레드 목록, 채팅, 승인처럼 직접 쓰는 화면부터 동작하게 만들어요.
2. 클라이언트와 서버가 함께 쓰는 와이어 타입을 `crates/protocol`로 옮겨요.
3. 서버 기능을 하나씩 `crates/server`로 옮겨서 Node 서버를 대체해요.

## 구조

[![tern 코드 지도](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)

블록 넓이는 코드 줄 수예요. 파일 블록 안의 가는 선 하나가 실제 코드 한 줄이에요. 들여쓰기와 길이도 그 줄 그대로예요. 오른쪽 아래는 그림을 그린 커밋과 날짜예요.

- 왼쪽은 데스크톱 앱이에요. 위에서부터 App(`crates/app`), Feature, 그 아래 Core와 Foundation이 있어요.
- Feature는 기능마다 로직, 뷰, 인터페이스 크레이트가 한 묶음이에요.
- 의존성은 아래로만 흘러요. 규칙은 `docs/crates.md`에 있고, CI가 `scripts/check-layers.py`로 검사해요.
- 오른쪽은 upstream 서버를 Rust로 옮기는 `crates/server`예요. Claude를 돌리는 Node 어댑터(`bridge/`)도 함께 표시했어요.

그림은 `scripts/crate-map.py`가 만들어요. main에 머지될 때마다 CI가 다시 그려서 `crate-map` 브랜치에 올려요.

```text
UPSTREAM_REF   포팅 기준점인 opficdev/t3code 커밋 SHA
upstream/      기준점 커밋의 체크아웃 (gitignore, scripts/fetch-upstream.sh로 받음)
```

## 지원 OS

macOS를 기준으로 만들고, Linux와 Windows 데스크톱에서도 돌아가는 것을 목표로 해요.

| OS | 상태 |
| --- | --- |
| macOS | 기준 플랫폼이에요. 앱, 서버, 미리보기 웹뷰, `tern.app` 번들, 키체인, 알림까지 모두 지원하고, CI가 워크스페이스 전체를 검사해요. |
| Linux | 소스에서 빌드해 실행할 수 있고, CI가 앱과 서버를 빌드하고 테스트해요. 오른쪽 패널의 브라우저 미리보기를 사용할 수 있어요. 알림과 비밀 저장소, 앱 전반의 Ctrl 단축키, 패키징([#490](https://github.com/terndotdev/tern/issues/490))은 아직 진행 중이에요. |
| Windows | 아직 빌드되지 않아요. 빌드와 CI([#489](https://github.com/terndotdev/tern/issues/489)), WebView2 미리보기([#488](https://github.com/terndotdev/tern/issues/488)), 알림과 자격 증명, 단축키, 설치 프로그램([#491](https://github.com/terndotdev/tern/issues/491))을 준비하고 있어요. |

## 실행

Rust 버전은 `rust-toolchain.toml`을 따라 rustup이 맞춰 줘요. OS마다 필요한 것이 하나씩 더 있어요.

- **macOS**: Xcode(Metal 셰이더 컴파일러 포함)
- **Linux**: GPUI, GTK 4.10 이상(Wayland 백엔드 포함), WebKitGTK 6.0(2.40 이상) 개발 라이브러리. Debian과 Ubuntu 패키지 이름은 `scripts/ci-gpui-packages.sh`의 `packages`에 적혀 있어요.

클론한 뒤 서버를 먼저 빌드하고 앱을 실행해요.

```sh
git clone https://github.com/terndotdev/tern.git
cd tern
cargo build -p tern-server
cargo run -p tern
```

tern은 빌드된 `tern-server`를 이 컴퓨터의 서버로 직접 띄우고, 자기 폴더에 따로 데이터를 저장해요. Claude는 Node로 도는 Claude 어댑터(`bridge/`)가 실행해요. 소스에서 실행할 때 Claude를 쓰려면 Node 22.18 이상에서 `bridge/`에 `npm ci --omit=optional`로 어댑터의 패키지를 설치해 주세요. 자세한 내용은 `docs/server.md`와 `docs/server-orchestration.md`의 "Provider bridge"에 있어요.

다른 컴퓨터의 서버는 앱의 연결 화면에서 페어링 링크나 주소와 코드로 추가해요. 개발 중에 서버 하나만 붙이려면 `TERN_SERVER`와 `TERN_TOKEN`으로 주소와 토큰을 넘길 수 있어요.

Linux에서 연결을 저장하려면 데스크톱 키링이 Secret Service를 제공하고 기본 컬렉션이 잠금 해제되어 있어야 해요. 이전에 파일에 저장한 연결 토큰은 키링에 저장된 것을 확인한 뒤 파일에서 지워요. 키링을 사용할 수 없으면 기존 토큰은 보관되니 키링을 시작하거나 잠금을 풀고 tern을 다시 실행하세요. 개발과 테스트에서는 `TERN_KEYCHAIN=off`와 별도의 `HOME`을 지정하면 임시 홈의 `tokens.json`을 사용해요.

```sh
TERN_SERVER=ws://127.0.0.1:3773 TERN_TOKEN=<토큰> cargo run -p tern
```

## upstream 기준점

`UPSTREAM_REF`에 적힌 커밋이 "upstream의 어느 커밋까지 따라왔는지"를 나타내요. `./scripts/fetch-upstream.sh`는 그 커밋을 `upstream/`에 shallow로 받아요. `upstream/`은 gitignore돼 있어요.

upstream 변경을 반영할 때는 기준점을 올리는 커밋을 따로 만들어요.

```sh
./scripts/fetch-upstream.sh --bump
git commit -am "chore(upstream): bump to $(git -C upstream rev-parse --short HEAD)"
```

submodule을 쓰지 않는 이유는, upstream에 `.gitmodules` 항목이 없는 gitlink가 있어서 재귀 submodule clone이 실패하기 때문이에요.

## 기여 규칙

기여 방법은 [CONTRIBUTING.md](CONTRIBUTING.md)에 있어요. PR 크기, 스택, 커밋 나누기, 리뷰 흐름, 검사, 안전 규칙을 다뤄요. 사람과 에이전트 모두 같은 규칙을 따라요.

## 라이선스

[MIT](LICENSE). upstream T3 Code의 저작권 표기를 함께 유지해요. T3 Code의 이름, 로고, 아이콘 같은 브랜드 자산은 쓰지 않아요([upstream TRADEMARK.md](https://github.com/pingdotgg/t3code/blob/main/TRADEMARK.md)).
