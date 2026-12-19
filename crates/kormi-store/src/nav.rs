//! Screens and the browser-like navigation history (back / forward stacks).

use kormi_core::RepoSummary;

/// Identity of a repository across hosts (`source_host == None` means GitHub).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RepoKey {
    pub owner: String,
    pub name: String,
    pub source_host: Option<String>,
}

impl RepoKey {
    pub fn new(owner: impl Into<String>, name: impl Into<String>, source_host: Option<String>) -> Self {
        RepoKey {
            owner: owner.into(),
            name: name.into(),
            source_host: source_host.filter(|h| !h.trim().is_empty()),
        }
    }

    pub fn from_summary(repo: &RepoSummary) -> Self {
        RepoKey::new(repo.owner.login.clone(), repo.name.clone(), repo.source_host.clone())
    }

    /// `owner/name` label.
    pub fn slug(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// Host label (`GitHub` when `source_host` is absent).
    pub fn host_label(&self) -> String {
        self.source_host.clone().unwrap_or_else(|| "GitHub".to_string())
    }
}

/// Every screen the content pane can show.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Screen {
    Explore,
    Charts,
    Search,
    Details(RepoKey),
    /// GitHub issue list of one repository (pushed from Details).
    Issues(RepoKey),
    /// GitHub pull request list of one repository (pushed from Details).
    Pulls(RepoKey),
    /// Developer profile of a GitHub user (pushed from Details, cards, reviews, issues…).
    DeveloperProfile { username: String },
    Library,
    Favourites,
    Starred,
    Recent,
    Tweaks,
    Account,
}

/// Sidebar entries. [`SidebarItem::ALL`] lists the browse rows (in display order); the Account row
/// sits in the sidebar's bottom block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidebarItem {
    Explore,
    Charts,
    Search,
    Library,
    Favourites,
    Starred,
    Recent,
    Tweaks,
    Account,
}

impl SidebarItem {
    pub const ALL: [SidebarItem; 8] = [
        SidebarItem::Explore,
        SidebarItem::Charts,
        SidebarItem::Search,
        SidebarItem::Library,
        SidebarItem::Favourites,
        SidebarItem::Starred,
        SidebarItem::Recent,
        SidebarItem::Tweaks,
    ];

    pub fn screen(self) -> Screen {
        match self {
            SidebarItem::Explore => Screen::Explore,
            SidebarItem::Charts => Screen::Charts,
            SidebarItem::Search => Screen::Search,
            SidebarItem::Library => Screen::Library,
            SidebarItem::Favourites => Screen::Favourites,
            SidebarItem::Starred => Screen::Starred,
            SidebarItem::Recent => Screen::Recent,
            SidebarItem::Tweaks => Screen::Tweaks,
            SidebarItem::Account => Screen::Account,
        }
    }

    pub fn of(screen: &Screen) -> Option<SidebarItem> {
        match screen {
            Screen::Explore => Some(SidebarItem::Explore),
            Screen::Charts => Some(SidebarItem::Charts),
            Screen::Search => Some(SidebarItem::Search),
            Screen::Library => Some(SidebarItem::Library),
            Screen::Favourites => Some(SidebarItem::Favourites),
            Screen::Starred => Some(SidebarItem::Starred),
            Screen::Recent => Some(SidebarItem::Recent),
            Screen::Tweaks => Some(SidebarItem::Tweaks),
            Screen::Account => Some(SidebarItem::Account),
            Screen::Details(_) | Screen::Issues(_) | Screen::Pulls(_) | Screen::DeveloperProfile { .. } => None,
        }
    }
}

/// Navigation stack. Top-level picks reset history; opening a repository pushes onto it.
#[derive(Clone, Debug)]
pub struct Nav {
    current: Screen,
    back: Vec<Screen>,
    forward: Vec<Screen>,
    /// Last top-level screen shown (keeps the sidebar highlight while a Details page is open).
    last_top: SidebarItem,
}

impl Default for Nav {
    fn default() -> Self {
        Nav::new()
    }
}

impl Nav {
    pub fn new() -> Self {
        Nav {
            current: Screen::Explore,
            back: Vec::new(),
            forward: Vec::new(),
            last_top: SidebarItem::Explore,
        }
    }

    pub fn current(&self) -> &Screen {
        &self.current
    }

    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Sidebar entry to highlight (the last top-level screen while viewing Details, or while
    /// Account was opened from a "sign in" prompt).
    pub fn sidebar_active(&self) -> SidebarItem {
        match SidebarItem::of(&self.current) {
            Some(SidebarItem::Account) if self.last_top != SidebarItem::Account => self.last_top,
            Some(item) => item,
            None => self.last_top,
        }
    }

    /// Pushes a screen (typically Details) onto the history, clearing the forward stack.
    pub fn push(&mut self, screen: Screen) {
        if screen == self.current {
            return;
        }
        let previous = std::mem::replace(&mut self.current, screen);
        self.back.push(previous);
        self.forward.clear();
        if let Some(top) = SidebarItem::of(&self.current) {
            self.last_top = top;
        }
    }

    /// Pushes a screen that is normally top-level (e.g. Account opened from a "sign in" prompt)
    /// while keeping the sidebar highlight on the flow the user came from. Going back returns to
    /// that flow.
    pub fn push_from_flow(&mut self, screen: Screen) {
        if screen == self.current {
            return;
        }
        let previous = std::mem::replace(&mut self.current, screen);
        self.back.push(previous);
        self.forward.clear();
    }

    /// Switches top-level screen, clearing history. A no-op when already there.
    pub fn select_top(&mut self, screen: Screen) {
        if SidebarItem::of(&screen).is_none() {
            self.push(screen);
            return;
        }
        self.back.clear();
        self.forward.clear();
        self.current = screen;
        if let Some(top) = SidebarItem::of(&self.current) {
            self.last_top = top;
        }
    }

    /// Goes back one step. Returns true when navigation happened.
    pub fn back(&mut self) -> bool {
        let Some(previous) = self.back.pop() else {
            return false;
        };
        let leaving = std::mem::replace(&mut self.current, previous);
        self.note_sidebar();
        self.forward.push(leaving);
        true
    }

    /// Goes forward one step. Returns true when navigation happened.
    pub fn forward(&mut self) -> bool {
        let Some(next) = self.forward.pop() else {
            return false;
        };
        let leaving = std::mem::replace(&mut self.current, next);
        self.note_sidebar();
        self.back.push(leaving);
        true
    }

    /// Updates the sidebar highlight after history navigation; Account opened from a flow keeps
    /// the flow highlighted instead of stealing it.
    fn note_sidebar(&mut self) {
        if let Some(top) = SidebarItem::of(&self.current) {
            if top == SidebarItem::Account && self.last_top != SidebarItem::Account {
                return;
            }
            self.last_top = top;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(owner: &str, name: &str) -> RepoKey {
        RepoKey::new(owner, name, None)
    }

    #[test]
    fn starts_on_explore_with_empty_history() {
        let nav = Nav::new();
        assert_eq!(*nav.current(), Screen::Explore);
        assert!(!nav.can_back());
        assert!(!nav.can_forward());
        assert_eq!(nav.sidebar_active(), SidebarItem::Explore);
    }

    #[test]
    fn details_push_and_back_forward_round_trip() {
        let mut nav = Nav::new();
        nav.push(Screen::Details(key("zed", "komi")));
        assert!(nav.can_back());
        assert!(!nav.can_forward());
        // Sidebar keeps the origin highlight while on Details.
        assert_eq!(nav.sidebar_active(), SidebarItem::Explore);
        assert!(nav.back());
        assert_eq!(*nav.current(), Screen::Explore);
        assert!(!nav.can_back());
        assert!(nav.can_forward());
        assert!(nav.forward());
        assert_eq!(*nav.current(), Screen::Details(key("zed", "komi")));
        assert!(nav.can_back());
        assert!(!nav.can_forward());
    }

    #[test]
    fn pushing_clears_forward_and_ignores_duplicates() {
        let mut nav = Nav::new();
        nav.push(Screen::Details(key("a", "one")));
        nav.back();
        assert!(nav.can_forward());
        nav.push(Screen::Details(key("b", "two")));
        assert!(!nav.can_forward());
        let len_before = nav.back.len();
        nav.push(Screen::Details(key("b", "two")));
        assert_eq!(nav.back.len(), len_before, "pushing the current screen is a no-op");
    }

    #[test]
    fn nested_details_navigate_back_in_order() {
        let mut nav = Nav::new();
        nav.select_top(Screen::Search);
        nav.push(Screen::Details(key("a", "one")));
        nav.push(Screen::Details(key("b", "two")));
        assert_eq!(nav.sidebar_active(), SidebarItem::Search);
        assert!(nav.back());
        assert_eq!(*nav.current(), Screen::Details(key("a", "one")));
        assert!(nav.back());
        assert_eq!(*nav.current(), Screen::Search);
        assert!(!nav.back());
    }

    #[test]
    fn selecting_top_level_resets_history() {
        let mut nav = Nav::new();
        nav.push(Screen::Details(key("a", "one")));
        nav.select_top(Screen::Library);
        assert_eq!(*nav.current(), Screen::Library);
        assert!(!nav.can_back());
        assert!(!nav.can_forward());
        assert_eq!(nav.sidebar_active(), SidebarItem::Library);
        // Selecting the current top-level screen keeps everything unchanged.
        nav.push(Screen::Details(key("a", "one")));
        nav.back();
        nav.select_top(Screen::Library);
        assert_eq!(*nav.current(), Screen::Library);
        assert!(!nav.can_back());
    }

    #[test]
    fn push_from_flow_keeps_sidebar_and_returns_on_back() {
        let mut nav = Nav::new();
        nav.select_top(Screen::Search);
        nav.push(Screen::Details(key("a", "one")));
        assert_eq!(nav.sidebar_active(), SidebarItem::Search);
        nav.push_from_flow(Screen::Account);
        assert_eq!(*nav.current(), Screen::Account);
        // Sidebar keeps highlighting the flow we came from instead of jumping to Account.
        assert_eq!(nav.sidebar_active(), SidebarItem::Search);
        assert!(nav.back());
        assert_eq!(*nav.current(), Screen::Details(key("a", "one")));
        assert_eq!(nav.sidebar_active(), SidebarItem::Search);
        // Pushing Account from itself is a no-op, even via the flow helper.
        nav.back();
        nav.push_from_flow(Screen::Account);
        let depth = nav.back.len();
        nav.push_from_flow(Screen::Account);
        assert_eq!(nav.back.len(), depth);
        // Sidebar selection of Account resets history like any top-level pick.
        nav.select_top(Screen::Account);
        assert_eq!(nav.sidebar_active(), SidebarItem::Account);
        assert!(!nav.can_back());
    }

    #[test]
    fn sidebar_items_map_to_screens() {
        for item in SidebarItem::ALL {
            let screen = item.screen();
            assert_eq!(SidebarItem::of(&screen), Some(item));
            assert!(Nav::new().sidebar_active() != item || item == SidebarItem::Explore);
        }
        assert_eq!(SidebarItem::of(&Screen::Details(key("a", "b"))), None);
        assert_eq!(SidebarItem::Account.screen(), Screen::Account);
        assert_eq!(SidebarItem::of(&Screen::Account), Some(SidebarItem::Account));
        assert_eq!(SidebarItem::Starred.screen(), Screen::Starred);
        assert_eq!(SidebarItem::of(&Screen::Starred), Some(SidebarItem::Starred));
        // Top-level selection of Starred resets history like every other browse destination.
        let mut nav = Nav::new();
        nav.push(Screen::Details(key("a", "b")));
        nav.select_top(Screen::Starred);
        assert_eq!(*nav.current(), Screen::Starred);
        assert!(!nav.can_back());
        assert_eq!(nav.sidebar_active(), SidebarItem::Starred);
        assert_eq!(key("a", "b").slug(), "a/b");
        assert_eq!(key("a", "b").host_label(), "GitHub");
        assert_eq!(RepoKey::new("a", "b", Some("codeberg.org".into())).host_label(), "codeberg.org");
        assert_eq!(RepoKey::new("a", "b", Some(String::new())).source_host, None);
    }
}
