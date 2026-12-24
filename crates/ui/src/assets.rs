//! The icons tern draws.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        AppWindow,
        AppWindowMac,
        Archive,
        ArchiveRestore,
        ArrowDownToLine,
        ArrowDownUp,
        ArrowLeftRight,
        ArrowRightLeft,
        ArrowUpRight,
        AtSign,
        BellOff,
        Bot,
        Box,
        Brain,
        CalendarClock,
        ChartNoAxesColumn,
        Camera,
        ChevronsDownUp,
        CircleAlert,
        CircleDashed,
        CircleDot,
        CirclePause,
        CircleStop,
        CircleSlash,
        Clock3,
        CloudUpload,
        CodeXml,
        Container,
        CornerUpRight,
        Download,
        ExternalLink,
        Expand,
        Eye,
        FileDiff,
        Files,
        FlaskConical,
        FoldHorizontal,
        FolderGit,
        FolderGit2,
        FolderOpen,
        FolderPlus,
        FolderTree,
        GalleryHorizontalEnd,
        Gauge,
        GitBranch,
        GitBranchPlus,
        GitCommitHorizontal,
        GitFork,
        GitMerge,
        GitPullRequest,
        GitPullRequestClosed,
        GitPullRequestDraft,
        Globe,
        GripHorizontal,
        Hammer,
        Hourglass,
        House,
        Image,
        ImageOff,
        KeyRound,
        Keyboard,
        Laptop,
        List,
        ListOrdered,
        ListPlus,
        ListTodo,
        Lock,
        Maximize2,
        Menu,
        MessageCircle,
        MessageCircleQuestionMark,
        MessageSquareDashed,
        MessageSquarePlus,
        MessagesSquare,
        Minimize2,
        MonitorUp,
        PanelBottom,
        PanelRight,
        Paperclip,
        Pencil,
        PictureInPicture2,
        RadioTower,
        Pin,
        Plug,
        Power,
        Redo2,
        Regex,
        RotateCcw,
        Search,
        Server,
        ServerOff,
        Shield,
        ShieldAlert,
        ShieldCheck,
        Shrink,
        SlidersHorizontal,
        Smartphone,
        Sparkles,
        SquareArrowOutUpRight,
        SquareMenu,
        SquarePen,
        SquareSlash,
        SunMoon,
        Tag,
        Terminal,
        TextSearch,
        TextWrap,
        Timer,
        Trash,
        Type,
        Unplug,
        UnfoldHorizontal,
        UserCheck,
        UserPlus,
        UserRound,
        UserRoundX,
        UsersRound,
        WholeWord,
        Workflow,
        Wrench,
        X,
        Zap,
    ]
);

/// GitHub's own icons, for what tern draws as GitHub does, its state badge
/// (`tern-listings-view`). From `@primer/octicons` 19.43.0, under the MIT
/// license in `licenses/OCTICONS`.
fn octicon(path: &str) -> Option<&'static [u8]> {
    Some(match path {
        "octicons/git-merge.svg" => include_bytes!("../assets/octicons/git-merge.svg"),
        "octicons/git-pull-request.svg" => {
            include_bytes!("../assets/octicons/git-pull-request.svg")
        }
        "octicons/git-pull-request-closed.svg" => {
            include_bytes!("../assets/octicons/git-pull-request-closed.svg")
        }
        "octicons/git-pull-request-draft.svg" => {
            include_bytes!("../assets/octicons/git-pull-request-draft.svg")
        }
        "octicons/issue-closed.svg" => include_bytes!("../assets/octicons/issue-closed.svg"),
        "octicons/issue-opened.svg" => include_bytes!("../assets/octicons/issue-opened.svg"),
        "octicons/skip.svg" => include_bytes!("../assets/octicons/skip.svg"),
        _ => return None,
    })
}

/// The icons GPUI Kit's components draw, and the few more tern draws.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = octicon(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
