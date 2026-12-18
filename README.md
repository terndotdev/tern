<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/icons/tern-dark.svg">
    <img src="assets/icons/tern-light.svg" width="80" height="80" alt="">
  </picture>
</p>

<h1 align="center">tern</h1>

<p align="center">Codex와 Claude Code, Antigravity로 여러 작업을 나란히 진행하는 데스크톱 앱이에요.</p>

<p align="center">
  <a href="#지원-os">지원 OS</a> ·
  <a href="#macos에-설치하기">시작하기</a> ·
  <a href="#구조">코드 지도</a> ·
  <a href="CONTRIBUTING.md">기여하기</a>
</p>

한 스레드에서 버그를 고치는 동안 다른 스레드에서는 새 기능을 만들 수 있어요. 각 스레드에 Git 워크트리를 따로 만들면 같은 저장소에서 작업해도 서로의 변경 사항이 섞이지 않아요.

- **작업 현황**에서 프로젝트의 스레드별 진행 상태와 각 GitHub 이슈를 맡은 스레드를 함께 볼 수 있어요. [작업 현황 사용법](docs/work-board.md)
- **변경 사항**을 파일별로 확인하고 내장 터미널에서 테스트를 실행해 보세요. 웹 앱이라면 오른쪽 패널의 브라우저에서 개발 서버를 열어 결과를 바로 볼 수 있어요.
- **원격 작업**을 하려면 연결 화면에서 페어링 링크를 열거나 서버 주소와 코드를 입력하세요. 다른 컴퓨터에서 실행 중인 서버의 프로젝트와 스레드를 볼 수 있어요.

> tern은 [T3 Code](https://github.com/pingdotgg/t3code) 소스 코드를 기반으로 만든 **비공식** 파생 프로젝트예요. T3 Tools, Inc.와 제휴 관계가 없으며, T3 Tools, Inc.가 보증하거나 함께 관리하지 않아요.

## 지원 OS

| OS | 지원 범위 |
| --- | --- |
| macOS | 기준 플랫폼이에요. Apple Silicon용 [디스크 이미지](#macos에-설치하기)로 설치할 수 있고, 브라우저 미리보기, 키체인과 알림을 지원해요. |
| Linux | 소스에서 빌드해 실행할 수 있어요. WebKitGTK 미리보기, Secret Service를 통한 연결 토큰 저장과 [데스크톱 알림](docs/notifications.md#linux-banners)을 지원해요. |
| Windows | 현재 지원하지 않아요. |

## macOS에 설치하기

Apple Silicon Mac에서는 [GitHub Releases](https://github.com/terndotdev/tern/releases/latest)에 올라온 디스크 이미지로 설치할 수 있어요. Intel Mac용 이미지는 아직 없으니 [소스에서 실행하기](#소스에서-실행하기)를 따라 주세요.

[tern-macos-arm64.dmg 내려받기](https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg)

터미널에서 받으려면 아래 명령을 실행하세요. 최신 버전의 디스크 이미지를 받아서 열어요.

```sh
curl -fL -o tern-macos-arm64.dmg https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg
open tern-macos-arm64.dmg
```

1. 열린 창에서 `tern.app`을 `Applications` 폴더 바로가기로 끌어다 놓으세요. 이전 버전이 있다고 물으면 `대치`를 누르세요.
2. 복사가 끝나면 Finder 사이드바의 `tern` 옆 꺼내기 버튼을 누르거나 `hdiutil detach /Volumes/tern`을 실행해 디스크 이미지를 꺼내세요. 받은 `tern-macos-arm64.dmg` 파일은 지워도 돼요.
3. `응용 프로그램` 폴더나 Spotlight에서 tern을 실행하세요. 디스크 이미지 안의 앱이 아니라 복사한 앱을 실행해야 해요.

새 버전이 나오면 같은 방법으로 받아 기존 앱을 대치하세요. 앱 안에서 업데이트하는 기능은 아직 없어요.

사용할 에이전트의 CLI는 따로 설치하고 로그인하세요. Codex는 `codex` 명령을 사용해요. Claude Code는 `claude` 명령과 Node.js 22.18 이상, npm이 필요하고, [Claude Agent SDK](#앱에서-claude-agent-sdk-설치하기)는 앱에서 설치해요. Antigravity는 `agy` 명령을 사용해요.

### 서명과 처음 실행

지금 배포하는 앱은 Apple Developer ID 인증서가 아닌 임시(ad hoc) 서명만 되어 있고, Apple의 공증(notarization)을 받지 않았어요. 그래서 처음 실행할 때 받은 방법에 따라 다음처럼 동작해요.

- **`curl`로 받았다면** 파일에 격리 속성이 붙지 않아 Gatekeeper 확인 없이 바로 열려요.
- **브라우저로 받았다면** Apple이 악성 코드가 없는지 확인할 수 없다는 안내창이 뜨고 앱이 열리지 않아요. `완료`를 누른 뒤 `시스템 설정` > `개인정보 보호 및 보안`의 보안 항목에서 `그래도 열기`를 누르고, 다시 뜨는 안내창에서 한 번 더 열기를 선택하세요. 한 번 허용하면 다음부터는 묻지 않아요.

`그래도 열기`가 보이지 않으면 아래 명령으로 복사한 앱의 격리 속성을 지운 뒤 다시 실행하세요.

```sh
xattr -dr com.apple.quarantine /Applications/tern.app
```

임시 서명은 빌드마다 달라져요. 그래서 새 버전으로 바꾸면 키체인에 저장한 연결 정보에 접근하거나 화면 기록, 손쉬운 사용 권한을 쓸 때 macOS가 다시 허용을 물을 수 있어요. Developer ID 서명과 공증은 준비 중이에요.

## 소스에서 실행하기

Git과 rustup을 설치하세요. rustup이 [프로젝트의 Rust 버전](rust-toolchain.toml)을 자동으로 선택해요. 운영체제에 따라 다음 도구도 필요해요.

- **macOS**에서는 Metal 셰이더 컴파일러가 포함된 Xcode를 설치하세요.
- **Linux**에서는 GPUI가 사용하는 시스템 라이브러리와 GTK 4.10 이상(Wayland 백엔드 포함), WebKitGTK 6.0(2.40 이상) 개발 패키지를 설치하세요. X11에서도 GTK의 Wayland 백엔드가 필요해요. [Debian과 Ubuntu 패키지 목록](scripts/ci-gpui-packages.sh)

사용할 에이전트의 CLI를 먼저 설치하고 로그인하세요. Codex는 `codex` 명령을 사용해요. Claude Code는 `claude` 명령과 Node.js 22.18 이상, npm이 필요해요. Antigravity는 `agy` 명령을 사용해요.

```sh
git clone https://github.com/terndotdev/tern.git
cd tern
```

소스에서 Claude Code를 쓰려면 아래 명령으로 어댑터의 의존성을 설치하세요. [Claude Agent SDK](docs/integrations.md#the-claude-agent-sdk)도 함께 설치되므로 앱에서 다시 설치할 필요가 없어요. Claude Code를 쓰지 않는다면 이 단계는 건너뛰세요.

```sh
(cd bridge && npm ci --omit=optional)
```

저장소 루트에서 서버를 먼저 빌드한 뒤 앱을 실행하세요.

```sh
cargo build -p tern-server
cargo run -p tern
```

앱을 열면 로컬 서버인 `tern-server`가 자동으로 시작돼요. tern은 자체 폴더에 데이터를 저장하고 T3 Code의 기존 대화나 설정을 가져오지 않아요.

**프로젝트 추가**에서 작업할 폴더를 선택하고 **새 스레드**에서 모델을 고르세요. 처음에는 “이 저장소에서 테스트를 실행하는 방법을 찾아줘”처럼 작은 요청으로 시작해 보세요.

### 앱에서 Claude Agent SDK 설치하기

SDK가 없는 서버에 연결했다면 설정의 **Claude Code** 항목에서 설치하거나, Claude에 첫 메시지를 보낼 때 뜨는 안내창에서 설치할 수 있어요. 설치에 동의하면 `tern-server`가 해당 서버에 SDK를 내려받아 설치해요.

tern은 서버에 설치한 SDK를 먼저 찾고, 없으면 `bridge/node_modules`에 있는 SDK를 사용해요.

### Linux에서 서버 연결 저장하기

저장된 서버에 다시 연결하려면 Secret Service를 제공하는 데스크톱 키링을 실행하고 기본 컬렉션의 잠금을 풀어 주세요. 키링을 사용할 수 없으면 저장된 연결 토큰을 읽을 수 없어요. 이때 새로 페어링하면 현재 실행 중에는 연결할 수 있지만, 앱을 다시 시작했을 때 연결을 복원할 토큰은 저장되지 않아요.

이전 버전에서 파일에 저장한 연결 토큰은 키링에 저장된 것을 확인한 뒤 파일에서 지워요. 키링을 사용할 수 없을 때는 기존 파일의 토큰이 그대로 남으니, 키링을 다시 사용할 수 있게 한 뒤 앱을 다시 실행하세요. 서버 자체의 자격 증명은 [서버 데이터 폴더](docs/server.md#credential-storage-on-linux)에 저장돼요.

## 구조

데스크톱 앱은 Rust와 [GPUI](https://gpui.rs)로 만들었어요. [Rust 서버](docs/server.md)가 스레드, Git, 터미널을 관리하고 Codex와 ACP 에이전트를 실행해요. Claude Code는 [Claude Agent SDK](docs/integrations.md#the-claude-agent-sdk)를 사용하는 [Node.js 어댑터](bridge/)를 거쳐 실행해요.

[![tern 코드 지도](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)

왼쪽은 데스크톱 앱, 오른쪽은 서버와 Claude 어댑터예요. 블록의 넓이는 코드 줄 수를 나타내고, 파일 안의 가는 선 하나가 코드 한 줄이에요. [크레이트별 역할과 의존성](docs/crates.md)을 보면서 지도를 읽을 수 있어요. CI가 `main`에 변경 사항이 합쳐질 때마다 [생성 스크립트](scripts/crate-map.py)로 지도를 다시 그려요.

## 기여하기

[기여 가이드](CONTRIBUTING.md)에서 이슈 작성, 로컬 검사와 PR 절차를 확인하세요. 테스트할 때는 별도의 임시 `HOME`과 `TERN_KEYCHAIN=off`를 사용하세요. 개발 중 특정 서버에만 연결하려면 `TERN_SERVER`와 `TERN_TOKEN`을 설정할 수 있어요.

앱을 빌드하고 실행할 때는 원본 저장소가 필요 없어요. 원본 변경 사항을 옮길 때만 [포팅 가이드](CLAUDE.md#porting)에 따라 [기준 커밋](UPSTREAM_REF)을 `./scripts/fetch-upstream.sh`로 받아요.

## 라이선스

[AGPL-3.0-only](LICENSE)를 적용해요. 원본에서 옮긴 코드는 [MIT 저작권 표기](licenses/T3-CODE)를 유지해요. [T3 Code의 이름과 로고, 아이콘](https://github.com/pingdotgg/t3code/blob/main/TRADEMARK.md)은 tern의 브랜드로 사용하지 않아요.
