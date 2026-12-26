# tern 설치

한국어 | [English](install.en.md)

tern은 앱과 함께 로컬 서버를 실행합니다. macOS와 Windows에서는 로컬 서버에 필요한 [Node.js](https://nodejs.org) 18.14 이상을 따로 설치하세요. Linux에서는 패키지 관리자가 Node.js도 함께 설치합니다.

## macOS

Apple Silicon Mac을 지원합니다.

1. [tern-macos-arm64.dmg](https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg)를 다운받으세요.
2. 다운받은 파일을 열고 tern을 응용 프로그램 폴더로 옮기세요.
3. 응용 프로그램 폴더에서 tern을 여세요. Apple 공증을 거친 앱이라 바로 실행할 수 있습니다. 인터넷에서 다운받은 앱이라는 안내가 나오면 **열기**를 선택하세요.

## Linux

x86_64용 패키지를 제공합니다.

**Ubuntu 24.04, 26.04**

1. [tern-linux-amd64.deb](https://github.com/terndotdev/tern/releases/latest/download/tern-linux-amd64.deb)를 다운받으세요.
2. 다운받은 폴더에서 패키지를 설치하세요.

	```bash
	sudo apt install ./tern-linux-amd64.deb
	```

**Arch Linux, CachyOS**

1. [tern-linux-x86_64.pkg.tar.zst](https://github.com/terndotdev/tern/releases/latest/download/tern-linux-x86_64.pkg.tar.zst)를 다운받으세요.
2. 다운받은 폴더에서 패키지를 설치하세요.

	```bash
	sudo pacman -U ./tern-linux-x86_64.pkg.tar.zst
	```

설치가 끝나면 앱 메뉴에서 tern을 열거나 터미널에서 `tern-desktop`을 실행하세요.

설치하기 전에 [패키지의 OpenPGP 서명과 체크섬을 확인](linux-release.md#verify-a-package-you-downloaded)할 수 있습니다. 서명 확인부터 설치까지 한 번에 처리하는 스크립트와 제거 방법은 [Linux 패키지 문서](linux-release.md)(영문)에서 확인할 수 있습니다.

## Windows

Windows 11 x86_64에서 관리자 권한 없이 현재 사용자 계정에 설치할 수 있습니다.

1. [tern-windows-x86_64.exe](https://github.com/terndotdev/tern/releases/latest/download/tern-windows-x86_64.exe)를 다운받으세요. [같은 릴리스](https://github.com/terndotdev/tern/releases/latest)에서 `SHA256SUMS-windows`, `SHA256SUMS-windows.sig`, `tern-release.asc`도 다운받으세요.
2. [체크섬의 OpenPGP 서명을 확인](windows-installer.md#verify-a-release)한 뒤 PowerShell에서 다음 명령을 실행하세요. 결과가 `SHA256SUMS-windows`의 설치 파일 항목과 일치해야 합니다.

	```powershell
	Get-FileHash .\tern-windows-x86_64.exe -Algorithm SHA256
	```

3. 설치 파일을 실행하세요. Authenticode 서명이 없어 SmartScreen이 경고할 수 있습니다. 출처와 파일을 확인한 경우에만 **추가 정보 → 실행**을 선택하세요.
4. 설치 완료 화면에 **Download Node.js** 링크가 보이면 Setup이 Node.js 18.14 이상을 확인하지 못한 것입니다. Node.js가 없다면 링크를 눌러 설치하세요. 이미 설치했다면 tern을 연 뒤 설정의 `로컬 서버` 항목에서 Node.js 위치를 선택하세요.
5. 시작 메뉴에서 tern을 여세요.

설치 위치와 제거 방법은 [Windows 설치 프로그램 문서](windows-installer.md#try-install-upgrade-and-uninstall)(영문)에서 확인할 수 있습니다.

## 첫 실행

tern은 컴퓨터에 설치된 Codex, Claude Code, Antigravity를 로그인해 둔 계정으로 실행합니다. 아직 설치하지 않았다면 설정의 `에이전트` 항목에서 각 에이전트를 설치하고 로그인할 수 있습니다.

## 업데이트

설정의 `정보` 항목에서 새 버전을 확인하고 설치할 수 있습니다. 직접 설치하려면 tern을 종료한 뒤 처음과 같은 방법으로 새 버전을 설치하세요. 저장된 연결과 스레드는 그대로 유지됩니다.
