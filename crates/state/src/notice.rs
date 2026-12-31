/// News that the sidebar's footer says, such as a change that went through, until the
/// user puts it away. It stays as the window goes to another server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub says: String,
    /// The email of an account in what it says, which shows masked until the cursor is
    /// over it.
    pub email: Option<String>,
}

impl From<String> for Notice {
    /// One that names no account.
    fn from(says: String) -> Self {
        Self { says, email: None }
    }
}

impl From<&str> for Notice {
    fn from(says: &str) -> Self {
        says.to_owned().into()
    }
}
