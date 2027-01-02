//! The names of what the state asks for that the page does not carry out yet. Each is
//! listed, so a new one is thought of here as it comes.

use tern_state::{Compose, Effect, GitRequest, LimitsRequest, Pane, Request, Watch};

/// `None` for what the page does.
pub fn request(request: &Request) -> Option<&'static str> {
    Some(match request {
        // Which thread the page follows goes by what the state has on screen.
        Request::Dispatch { .. }
        | Request::Send { .. }
        | Request::SearchMessages { .. }
        | Request::FollowConversation { .. }
        | Request::Watch {
            watch: Watch::Pressure,
            ..
        }
        | Request::Limits {
            request: LimitsRequest::Refresh,
            ..
        }
        | Request::Git {
            request: GitRequest::ReadStatus { .. },
            ..
        } => return None,
        Request::ChangeProject { .. } => "changeProject",
        Request::MakeNoProject { .. } => "makeNoProject",
        Request::CheckProvider { .. } => "checkProvider",
        Request::CheckProviders { .. } => "checkProviders",
        Request::FollowSetup { .. } => "followSetup",
        Request::FollowBeside { .. } => "followBeside",
        Request::CloseTerminal { .. } => "closeTerminal",
        Request::Watch { .. } => "watch",
        Request::Limits { .. } => "limits",
        Request::Accounts(..) => "accounts",
        Request::ClaudeSetup { .. } => "claudeSetup",
        Request::LoadAttachment { .. } => "loadAttachment",
        Request::ReadFile { .. } => "readFile",
        Request::SearchFiles { .. } => "searchFiles",
        Request::StopSearch { .. } => "stopSearch",
        Request::ReadArchive { .. } => "readArchive",
        Request::Workflows { .. } => "workflows",
        Request::Git { .. } => "git",
        Request::CloseDevice { .. } => "closeDevice",
        Request::TellBrowsers { .. } => "tellBrowsers",
        Request::Answer { .. } => "answer",
        Request::WriteFile(..) => "writeFile",
        Request::Stash(..) => "stash",
    })
}

/// `None` where there is nothing to do on the page.
pub fn effect(effect: &Effect) -> Option<&'static str> {
    Some(match effect {
        // The card that is selected says it, and the page has neither a panel nor a thread.
        Effect::Moved | Effect::PanelCame(_) => return None,
        // The text field of the page hears these.
        Effect::Compose(Compose {
            pane: Pane::Main, ..
        })
        | Effect::DraftBack(Pane::Main) => return None,
        Effect::PanelTaken { .. } => "panelTaken",
        Effect::BesideMoved => "besideMoved",
        Effect::SideChatEnded { .. } => "sideChatEnded",
        Effect::AskForSdk { .. } => "askForSdk",
        Effect::LookFor(..) => "lookFor",
        Effect::TreesMoved => "treesMoved",
        Effect::Tell(..) => "tell",
        Effect::NoProjectRefused(..) => "noProjectRefused",
        Effect::ServerGone => "serverGone",
        Effect::TitleKept => "titleKept",
        Effect::TitleFailed(..) => "titleFailed",
        Effect::DrawerClosed => "drawerClosed",
        Effect::Accounts(..) => "accounts",
        Effect::HeldBack(..) => "heldBack",
        Effect::WorkflowActFailed { .. } => "workflowActFailed",
        Effect::FormAnswered { .. } => "formAnswered",
        Effect::DeviceListShown => "deviceListShown",
        Effect::Refocus(..) => "refocus",
        Effect::Git(..) => "git",
        Effect::Save(..) => "save",
        Effect::Leave(..) => "leave",
        Effect::Compose(..) => "compose",
        Effect::DraftBack(..) => "draftBack",
        Effect::EditOvertaken(..) => "editOvertaken",
        Effect::AnswerOn(..) => "answerOn",
        Effect::AnswerCarried(..) => "answerCarried",
        Effect::AnswerRefused(..) => "answerRefused",
    })
}
