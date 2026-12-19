<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/icons/tern-dark.svg">
    <img src="assets/icons/tern-light.svg" width="80" height="80" alt="tern 로고">
  </picture>
</p>

<h1 align="center">tern</h1>

<p align="center">코딩 에이전트 여러 개를 한 화면에서 나란히 돌리는 네이티브 데스크톱 앱이에요.</p>

<p align="center">
  <a href="https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg"><strong>다운로드</strong></a> |
  <a href="https://github.com/terndotdev/tern/releases">릴리스</a> |
  <a href="#문서">문서</a> |
  <a href="CONTRIBUTING.md">기여하기</a>
</p>

tern은 내 컴퓨터에 설치된 코딩 에이전트를 실행하고, 그 작업을 빠른 화면 하나에 모아 보여 줘요. 한 스레드에서 버그를 고치는 동안 다른 스레드에서 새 기능을 만들고, 끝나면 알림으로 알려 줘요.

Codex, Claude Code, Antigravity를 지원해요. 컴퓨터에 설치하고 로그인해 둔 에이전트라면 tern이 그대로 이어서 써요.

> tern은 [T3 Code](https://github.com/pingdotgg/t3code) 소스 코드를 바탕으로 만든 **비공식** 파생 프로젝트예요. T3 Tools, Inc.와 제휴 관계가 없고, T3 Tools, Inc.가 보증하거나 함께 관리하지 않아요.

## 무엇을 할 수 있나요

- **내 구독 그대로.** tern은 토큰을 팔지 않아요. 이미 로그인해 둔 에이전트를 그대로 실행해요.
- **에이전트를 한곳에서.** 스레드마다 다른 에이전트와 모델을 고를 수 있어요. Claude 계정을 여러 개 등록해 두고, 사용 한도에 닿으면 다른 계정으로 바꿔 같은 대화를 이어 갈 수 있어요.
- **Git이 기본.** 스레드마다 워크트리를 따로 만들 수 있어서 같은 저장소에서 작업해도 변경 사항이 섞이지 않아요. 변경 사항을 파일별로 확인하고, 커밋하고, 풀 리퀘스트를 열 수 있어요. 풀 리퀘스트와 이슈 화면에서는 각 항목을 맡은 스레드가 입력을 기다리는지, 실패했는지 바로 보여요.
- **작업 도구가 옆에.** 내장 터미널, 오른쪽 패널의 브라우저, iOS 시뮬레이터와 Android 에뮬레이터 화면을 앱 안에서 바로 열 수 있어요.
- **원격 작업.** 다른 컴퓨터에서 돌고 있는 tern 서버에 페어링 링크나 주소와 코드로 연결해, 그 컴퓨터의 프로젝트와 스레드를 다룰 수 있어요.
- **빠르게.** Electron이 아닌 Rust와 [GPUI](https://gpui.rs)로 만들었어요. 서버도 Rust로 옮겨 이 Mac에서 함께 돌아요.
- **열린 소스.** 소스 코드는 [AGPL-3.0](LICENSE)으로 공개돼 있어요.

## 설치

### macOS

Apple Silicon Mac용 디스크 이미지를 받아 설치하세요. Apple의 공증을 받은 앱이라 받은 뒤 바로 열려요.

[tern-macos-arm64.dmg 내려받기](https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg)

1. 디스크 이미지를 열고 `tern.app`을 `Applications` 폴더로 끌어다 놓으세요.
2. `응용 프로그램` 폴더나 Spotlight에서 tern을 실행하세요.

새 버전이 나오면 같은 방법으로 받아 기존 앱을 대치하세요. Intel Mac용 이미지는 아직 없어서, [소스에서 빌드](#소스에서-빌드하기)해야 해요.

### Linux

지금은 [소스에서 빌드](#소스에서-빌드하기)해서 실행할 수 있어요. Ubuntu와 Arch Linux용 패키지는 준비 중이에요.

### Windows

아직 지원하지 않아요.

### 에이전트 로그인

tern을 쓰려면 에이전트가 하나 이상 설치되어 있고 로그인되어 있어야 해요.

- **Codex:** [Codex CLI](https://developers.openai.com/codex/cli)를 설치하고 `codex login`을 실행하세요.
- **Claude Code:** [Claude Code](https://claude.com/product/claude-code)와 Node.js 22.18 이상을 설치하고 `claude auth login`을 실행하세요. Claude Agent SDK는 처음 쓸 때 tern이 설치를 안내해요.
- **Antigravity:** Antigravity를 설치하고 `agy` 명령을 쓸 수 있게 해 두세요.

설치한 도구를 tern이 찾지 못하면 설정에서 경로를 직접 지정할 수 있어요.

### 받은 파일 검증하기

릴리스마다 `SHA256SUMS-macos`와 그 서명 `SHA256SUMS-macos.sig`, 서명 키 `tern-release.asc`가 함께 올라가요. 릴리스 서명 키의 지문은 아래와 같아요.

```text
B796 37B7 0295 E3DE 97E0  E815 729C 5633 9AF5 D111
```

## 소스에서 빌드하기

Git과 [rustup](https://rustup.rs)을 설치하세요. rustup이 [프로젝트의 Rust 버전](rust-toolchain.toml)을 알아서 골라요.

- **macOS:** Metal 셰이더 컴파일러가 들어 있는 Xcode가 필요해요.
- **Linux:** GTK 4.10 이상(Wayland 백엔드 포함)과 WebKitGTK 6.0(2.40 이상) 개발 패키지가 필요해요. Debian과 Ubuntu에서 설치할 패키지는 [이 목록](scripts/ci-gpui-packages.sh)에 있어요. 저장한 서버 연결을 다시 쓰려면 Secret Service를 제공하는 키링이 필요해요([자세히](docs/server.md#credential-storage-on-linux)).

```bash
git clone https://github.com/terndotdev/tern.git && cd tern
```

Claude Code를 쓰려면 어댑터의 의존성을 설치하세요.

```bash
(cd bridge && npm ci --omit=optional)
```

서버를 빌드한 뒤 앱을 실행하세요.

```bash
cargo build -p tern-server && cargo run -p tern
```

앱을 열면 이 컴퓨터의 서버인 `tern-server`가 함께 시작돼요. tern은 자기 폴더에만 데이터를 저장하고, T3 Code의 대화나 설정은 가져오지 않아요.

## 문서

- [Claude 계정과 전환](docs/accounts.md)
- [알림과 Dock 배지](docs/notifications.md)
- [외부 도구와 SDK 찾기](docs/integrations.md)
- [이 컴퓨터의 서버](docs/server.md)
- [릴리스와 서명](docs/release.md)
- [크레이트 구조](docs/crates.md)

문서는 영어로 쓰여 있어요.

## 기여하기

- 이슈를 쓰거나 풀 리퀘스트를 열기 전에 [CONTRIBUTING.md](CONTRIBUTING.md)를 읽어 주세요.
- 테스트할 때는 임시 `HOME`과 `TERN_KEYCHAIN=off`를 쓰세요. 실제 데이터와 키체인을 건드리지 않아요.
- 코드 구조는 [크레이트 지도](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)와 [크레이트별 역할](docs/crates.md)에서 볼 수 있어요. 앱은 GPUI, 서버는 Rust, Claude Code는 [Node.js 어댑터](bridge/)를 거쳐 실행돼요.
- 원본 변경 사항을 옮길 때만 [기준 커밋](UPSTREAM_REF)을 `./scripts/fetch-upstream.sh`로 받아요. 빌드와 실행에는 필요 없어요.

## 라이선스

tern은 [AGPL-3.0-only](LICENSE)로 배포해요. T3 Code에서 옮긴 코드는 [MIT 저작권 표기](licenses/T3-CODE)를 지켜요.

## 상표

T3 Code의 이름, 워드마크, 로고, 앱 아이콘은 T3 Tools, Inc.의 것이고 tern은 이를 쓰지 않아요([T3 Code 상표 정책](https://github.com/pingdotgg/t3code/blob/main/TRADEMARK.md)). tern이라는 이름과 로고는 이 프로젝트의 것이에요. tern을 포크해서 배포한다면 이름과 로고를 바꾸고, 공식 tern이 아니라는 점을 분명히 밝혀 주세요.
