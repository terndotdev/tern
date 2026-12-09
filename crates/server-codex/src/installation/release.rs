//! Release descriptions come from the installer, never from provider settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    MacArm64,
    MacX64,
    LinuxArm64,
    LinuxX64,
    WindowsArm64,
    WindowsX64,
}

impl Target {
    pub fn current() -> Option<Self> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => Some(Self::MacArm64),
            ("macos", "x86_64") => Some(Self::MacX64),
            ("linux", "aarch64") => Some(Self::LinuxArm64),
            ("linux", "x86_64") => Some(Self::LinuxX64),
            ("windows", "aarch64") => Some(Self::WindowsArm64),
            ("windows", "x86_64") => Some(Self::WindowsX64),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MacArm64 => "aarch64-apple-darwin",
            Self::MacX64 => "x86_64-apple-darwin",
            Self::LinuxArm64 => "aarch64-unknown-linux-musl",
            Self::LinuxX64 => "x86_64-unknown-linux-musl",
            Self::WindowsArm64 => "aarch64-pc-windows-msvc",
            Self::WindowsX64 => "x86_64-pc-windows-msvc",
        }
    }

    pub(super) fn windows(self) -> bool {
        matches!(self, Self::WindowsArm64 | Self::WindowsX64)
    }

    pub(super) fn executable(self, stem: &str) -> String {
        if self.windows() {
            format!("{stem}.exe")
        } else {
            stem.to_owned()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    target: Target,
    version: String,
    sha256: String,
    archive_bytes: Option<u64>,
}

impl Release {
    pub fn new(
        target: Target,
        version: String,
        sha256: String,
        archive_bytes: Option<u64>,
    ) -> Option<Self> {
        (valid_version(&version) && valid_digest(&sha256) && archive_bytes != Some(0)).then_some(
            Self {
                target,
                version,
                sha256,
                archive_bytes,
            },
        )
    }

    pub fn pinned(target: Target) -> Self {
        let (sha256, bytes) = match target {
            Target::MacArm64 => (
                "55a440cb579f970abe7c79ab181e54b0ea4c419be99f333bbd868eebac9c21f0",
                165_951_869,
            ),
            Target::MacX64 => (
                "1cb65690230be5982c654ba2655e3a3b594dce9c55b780e78bfdfeff829d7ad9",
                180_076_524,
            ),
            Target::LinuxArm64 => (
                "7821b77dda2e6283fb1f63f3165177a271da8833e857cf673c6ca1c9db3bfcc6",
                187_370_368,
            ),
            Target::LinuxX64 => (
                "1d44b28bc4ac9937d7d3532264baa68a507ce364956a0d4ebb856f331cdee254",
                199_694_962,
            ),
            Target::WindowsArm64 => (
                "9383152a72f97bb5dd148493c8214e4fed38d805aa2c3297cb3739f7f130becf",
                187_024_318,
            ),
            Target::WindowsX64 => (
                "d559bb88e74d471265857b93b7f19bc250dae527673b9191b33534478093f6bc",
                202_589_789,
            ),
        };
        Self {
            target,
            version: "0.166.0".into(),
            sha256: sha256.into(),
            archive_bytes: Some(bytes),
        }
    }

    pub fn target(&self) -> Target {
        self.target
    }
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
    pub fn archive_bytes(&self) -> Option<u64> {
        self.archive_bytes
    }

    pub fn url(&self) -> String {
        format!(
            "https://github.com/openai/codex/releases/download/rust-v{}/codex-package-{}.tar.gz",
            self.version,
            self.target.as_str()
        )
    }
}

pub(super) fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(super) fn valid_version(version: &str) -> bool {
    let (base, suffix) = version
        .split_once('-')
        .map_or((version, None), |(base, suffix)| (base, Some(suffix)));
    let mut parts = base.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    }) && parts.next().is_none()
        && suffix.is_none_or(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        })
}
