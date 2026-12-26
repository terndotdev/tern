<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/icons/tern-dark.svg">
    <img src="assets/icons/tern-light.svg" width="80" height="80" alt="tern 로고">
  </picture>
</p>

<h1 align="center">tern</h1>

<p align="center">여러 코딩 에이전트를 한 화면에서 동시에 실행하는 네이티브 데스크탑 앱입니다.</p>

<p align="center">
  <a href="https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg"><strong>다운로드</strong></a> |
  <a href="https://github.com/terndotdev/tern/releases">릴리스</a> |
  <a href="https://github.com/terndotdev/tern/issues">이슈</a>
</p>

<p align="center">한국어 | <a href="README.en.md">English</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/readme/hero-dark.webp">
    <img src=".github/readme/hero-light.webp" width="100%" alt="tern 데스크탑 앱 화면. 왼쪽 사이드바에 작업 중, 승인 대기, 완료 상태의 Codex 스레드와 브랜치 이름이 표시되어 있습니다. 가운데에는 검색 API에 요청 한도를 추가한 스레드의 요약, 코드, 확인 결과 표가 있습니다. 오른쪽 패널에는 변경된 파일 3개의 diff가 보입니다.">
  </picture>
</p>

tern은 컴퓨터에 설치된 코딩 에이전트를 하나의 빠른 창에서 실행하고 관리합니다. 한 스레드에서 버그를 수정하는 동안 다른 스레드에서 새 기능을 개발할 수 있으며 작업이 끝나면 완료 알림을 보냅니다.

Codex, Claude Code, Antigravity를 지원합니다.

> tern은 [T3 Code](https://github.com/pingdotgg/t3code) 소스 코드를 기반으로 만든 **비공식** 파생 프로젝트입니다. T3 Tools, Inc.와 제휴, 보증 또는 공동 관리 관계가 없습니다.

## 주요 기능

- **기존 구독 그대로**: 컴퓨터에 설치하고 로그인해 둔 에이전트를 그대로 실행합니다.
- **여러 에이전트를 한곳에서**: 스레드마다 다른 에이전트와 모델을 선택할 수 있습니다. Claude 계정을 여러 개 등록해 두면 사용 한도에 도달했을 때 다른 계정으로 전환해 같은 대화를 이어 갈 수 있습니다.
- **Git 기본 통합**: 스레드마다 별도의 워크트리를 생성할 수 있어 같은 저장소에서 작업해도 변경 사항이 섞이지 않습니다. 파일별 diff 확인부터 커밋, 풀 리퀘스트 생성까지 앱 안에서 처리할 수 있습니다. 풀 리퀘스트와 이슈 화면에서는 각 항목을 맡은 스레드의 입력 대기나 실패 여부를 한눈에 확인할 수 있습니다.
- **내장 개발 도구**: 터미널, 오른쪽 패널 브라우저, iOS 시뮬레이터, Android 에뮬레이터 화면을 앱 안에서 바로 열 수 있습니다. iOS 시뮬레이터는 macOS에서만 지원합니다.
- **네이티브 성능**: Electron 대신 Rust와 [GPUI](https://gpui.rs)로 만들었습니다. 서버 역시 Rust로 작성되어 컴퓨터에서 앱과 함께 실행됩니다.
- **오픈소스**: 소스 코드는 [AGPL-3.0](LICENSE) 라이선스로 공개되어 있습니다.

## 설치

| OS | 설치 방법 |
| --- | --- |
| macOS | [tern-macos-arm64.dmg](https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg) 다운로드 |
| Ubuntu 24.04, 26.04 | [최신 릴리스](https://github.com/terndotdev/tern/releases/latest)에서 `.deb` 패키지 설치 |
| Arch Linux, CachyOS | [최신 릴리스](https://github.com/terndotdev/tern/releases/latest)에서 `.pkg.tar.zst` 패키지 설치 |
| Windows 11 x86_64 | [최신 릴리스](https://github.com/terndotdev/tern/releases/latest)에서 `tern-windows-x86_64.exe` 다운로드 ([설치 안내](#windows에-설치하기)) |

macOS는 Apple Silicon Mac을 지원합니다. Apple 공증을 거쳐 다운받은 뒤 바로 실행할 수 있습니다. Linux 패키지는 x86_64용이며 자세한 설치 방법은 [Linux 설치 안내](docs/linux-release.md)에서 확인할 수 있습니다.

새 버전이 출시되면 같은 방법으로 설치하면 됩니다. 저장된 연결과 스레드는 그대로 유지됩니다.

처음 실행하면 설정의 `에이전트` 항목에서 각 에이전트를 설치하고 로그인할 수 있습니다.

### Windows에 설치하기

Windows 11 x86_64에서 관리자 권한 없이 현재 사용자 계정에 설치할 수 있습니다. 로컬 서버를 실행하려면 [Node.js](https://nodejs.org) 18.14 이상을 별도로 설치하세요.

1. [최신 릴리스](https://github.com/terndotdev/tern/releases/latest)에서 설치 파일 `tern-windows-x86_64.exe`를 받으세요. 같은 릴리스에서 `SHA256SUMS-windows`, `SHA256SUMS-windows.sig`, `tern-release.asc`도 받으세요.
2. [체크섬의 OpenPGP 서명을 확인](docs/windows-installer.md#verify-a-release)한 뒤 PowerShell에서 `Get-FileHash .\tern-windows-x86_64.exe -Algorithm SHA256`을 실행하세요. 결과가 `SHA256SUMS-windows`의 설치 파일 항목과 일치해야 합니다.
3. 설치 파일을 실행하세요. Authenticode 서명이 없어 SmartScreen이 경고할 수 있습니다. 출처와 파일을 확인한 경우에만 **추가 정보 → 실행**을 선택하세요. 설치가 끝나면 시작 메뉴에서 tern을 여세요.

## 코드 구조

[![tern 코드 구조](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)

- **데스크탑 앱**: Rust와 [GPUI](https://gpui.rs)로 작성했습니다.
- **[Rust 서버](docs/server.md)**: 스레드, Git, 터미널을 관리하고 Codex와 Antigravity를 실행합니다.
- **[Node.js 어댑터](bridge/)**: [Claude Agent SDK](docs/integrations.md#the-claude-agent-sdk)를 통해 Claude Code를 실행합니다.
- **[웹 클라이언트](web/)**: React와 TypeScript로 구성되어 있습니다.

각 블록의 넓이는 코드 줄 수에 비례하고 파일 안의 가는 선 하나가 코드 한 줄에 해당합니다. [크레이트별 역할과 의존성](docs/crates.md)을 함께 참고하면 전체 구조를 쉽게 파악할 수 있습니다. `main`에 변경 사항이 병합될 때마다 CI가 [생성 스크립트](scripts/crate-map.py)로 다이어그램을 갱신합니다.

## 피드백

버그를 발견했거나 원하는 기능이 있다면 [이슈](https://github.com/terndotdev/tern/issues)에 남겨 주세요. 코드로 기여하려면 [CONTRIBUTING.md](CONTRIBUTING.md)를 먼저 확인해 주세요.

## 라이선스

tern은 [AGPL-3.0-only](LICENSE) 라이선스로 배포됩니다. T3 Code에서 가져온 코드는 [MIT 저작권 고지](licenses/T3-CODE)를 유지합니다.

## 상표

T3 Code의 이름, 워드마크, 로고, 앱 아이콘에 대한 권리는 T3 Tools, Inc.에 귀속되며 tern은 이를 사용하지 않습니다([T3 Code 상표 정책](https://github.com/pingdotgg/t3code/blob/main/TRADEMARK.md)). tern의 이름과 로고 역시 이 프로젝트에 귀속됩니다. tern을 포크해 배포하는 경우 이름과 로고를 변경하고 공식 tern이 아님을 명확히 밝혀야 합니다.
