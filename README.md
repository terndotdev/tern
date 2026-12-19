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
  <a href="https://github.com/terndotdev/tern/issues">이슈</a>
</p>

<p align="center">한국어 | <a href="README.en.md">English</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/readme/hero-dark.webp">
    <img src=".github/readme/hero-light.webp" width="100%" alt="tern 데스크톱 앱 화면. 왼쪽 사이드바에 작업 중, 승인 대기, 완료 상태의 Codex 스레드가 브랜치 이름과 함께 있고, 가운데에는 검색 API에 요청 한도를 추가하는 작업을 끝낸 스레드의 요약과 코드, 확인 결과 표가, 오른쪽 패널에는 바뀐 파일 3개의 diff가 보여요.">
  </picture>
</p>

tern은 내 컴퓨터에 설치된 코딩 에이전트를 실행하고, 그 작업을 빠른 화면 하나에 모아 보여 줘요. 한 스레드에서 버그를 고치는 동안 다른 스레드에서 새 기능을 만들고, 끝나면 알림으로 알려 줘요.

Codex, Claude Code, Antigravity를 지원해요. 컴퓨터에 설치하고 로그인해 둔 에이전트라면 tern이 그대로 이어서 써요.

> tern은 [T3 Code](https://github.com/pingdotgg/t3code) 소스 코드를 바탕으로 만든 **비공식** 파생 프로젝트예요. T3 Tools, Inc.와 제휴 관계가 없고, T3 Tools, Inc.가 보증하거나 함께 관리하지 않아요.

## 무엇을 할 수 있나요

- **내 구독 그대로.** tern은 토큰을 팔지 않아요. 이미 로그인해 둔 에이전트를 그대로 실행해요.
- **에이전트를 한곳에서.** 스레드마다 다른 에이전트와 모델을 고를 수 있어요. Claude 계정을 여러 개 등록해 두고, 사용 한도에 닿으면 다른 계정으로 바꿔 같은 대화를 이어 갈 수 있어요.
- **Git이 기본.** 스레드마다 워크트리를 따로 만들 수 있어서 같은 저장소에서 작업해도 변경 사항이 섞이지 않아요. 변경 사항을 파일별로 확인하고, 커밋하고, 풀 리퀘스트를 열 수 있어요. 풀 리퀘스트와 이슈 화면에서는 각 항목을 맡은 스레드가 입력을 기다리는지, 실패했는지 바로 보여요.
- **작업 도구가 옆에.** 내장 터미널, 오른쪽 패널의 브라우저, iOS 시뮬레이터와 Android 에뮬레이터 화면을 앱 안에서 바로 열 수 있어요. iOS 시뮬레이터는 macOS에서만 열려요.
- **원격 작업.** 다른 컴퓨터에서 돌고 있는 tern 서버에 페어링 링크나 주소와 코드로 연결해, 그 컴퓨터의 프로젝트와 스레드를 다룰 수 있어요.
- **빠르게.** Electron이 아닌 Rust와 [GPUI](https://gpui.rs)로 만들었어요. 서버도 Rust로 옮겨 내 컴퓨터에서 앱과 함께 돌아요.
- **열린 소스.** 소스 코드는 [AGPL-3.0](LICENSE)으로 공개돼 있어요.

## 설치

| 플랫폼 | 설치 방법 |
| --- | --- |
| macOS | [tern-macos-arm64.dmg](https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg)를 열고 `tern.app`을 `Applications`로 끌어다 놓기 |
| Linux | [최신 릴리스](https://github.com/terndotdev/tern/releases/latest)에서 Ubuntu 24.04, 26.04는 `.deb`, Arch Linux와 CachyOS는 `.pkg.tar.zst` 패키지를 받아 설치하기. 서명까지 확인하는 설치 방법은 [Linux 설치 안내](docs/linux-release.md)에 있어요 |
| Windows | 아직 지원하지 않아요 |

macOS는 Apple Silicon Mac을 지원해요. 앱은 Apple의 공증을 받아서 받은 뒤 바로 열려요. Linux 패키지는 x86_64용이에요.

새 버전이 나오면 같은 방법으로 받아 설치하세요. macOS에서는 기존 앱을 덮어쓰고, Linux에서는 새 패키지를 설치하면 바뀌어요. 저장된 연결과 스레드는 그대로 남아요.

tern은 컴퓨터에 설치된 Codex, Claude Code, Antigravity를 실행하고, 각 에이전트에 로그인해 둔 계정을 그대로 써요. 처음 열면 설정의 `에이전트` 항목에서 설치와 로그인을 할 수 있어요.

### 받은 파일 검증하기

릴리스마다 플랫폼별 체크섬 파일(`SHA256SUMS-macos`, `SHA256SUMS-linux`)과 그 서명(`.sig`), 서명 키 `tern-release.asc`가 함께 올라가요. 받은 파일이 체크섬과 맞는지, 체크섬 파일의 서명이 아래 지문의 키로 되어 있는지 확인하면 돼요.

```text
B796 37B7 0295 E3DE 97E0  E815 729C 5633 9AF5 D111
```

## 피드백

버그를 찾았거나 원하는 기능이 있으면 [이슈](https://github.com/terndotdev/tern/issues)로 알려 주세요. 코드로 기여하고 싶다면 [CONTRIBUTING.md](CONTRIBUTING.md)를 먼저 읽어 주세요.

## 라이선스

tern은 [AGPL-3.0-only](LICENSE)로 배포해요. T3 Code에서 옮긴 코드는 [MIT 저작권 표기](licenses/T3-CODE)를 지켜요.

## 상표

T3 Code의 이름, 워드마크, 로고, 앱 아이콘은 T3 Tools, Inc.의 것이고 tern은 이를 쓰지 않아요([T3 Code 상표 정책](https://github.com/pingdotgg/t3code/blob/main/TRADEMARK.md)). tern이라는 이름과 로고는 이 프로젝트의 것이에요. tern을 포크해서 배포한다면 이름과 로고를 바꾸고, 공식 tern이 아니라는 점을 분명히 밝혀 주세요.
