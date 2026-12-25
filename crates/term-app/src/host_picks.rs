//! Several hosts and groups at once, on the page for hosts: what has been ticked in the list, and
//! what is done with all of it.

use std::collections::HashSet;

use gpui::{AnyElement, Context, Keystroke, Modifiers, div, prelude::*, px};
use term_ssh::{SSH_CONFIG_GROUP, SshHostGroup, SshHostProfile, group_matches_tree};

use crate::host_list::DEFAULT_GROUP;
use crate::icons::Icons;
use crate::modals::{ConfirmState, HostPane, WorkspacePage};
use crate::ui;
use crate::workspace::WorkspaceView;

/// What has been ticked in the list of hosts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picks {
    /// By their ids.
    hosts: HashSet<String>,
    /// By their names, the groups that are ticked with everything in them. A group whose hosts were
    /// ticked one by one is not among them.
    groups: HashSet<String>,
    /// The host that was clicked last. A range goes on from there.
    last: Option<String>,
}

/// How much of a group is ticked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ticked {
    Nothing,
    Some,
    All,
}

/// What a tick on a group is about.
#[derive(Debug)]
pub struct Branch<'a> {
    name: &'a str,
    hosts: Vec<&'a str>,
    groups: Vec<&'a str>,
}

impl<'a> Branch<'a> {
    /// `hosts` are those on view. While they `are_all`, the group is meant as well, and not only the
    /// hosts in it.
    pub fn new(
        name: &'a str,
        hosts: &'a [SshHostProfile],
        groups: &'a [SshHostGroup],
        are_all: bool,
    ) -> Self {
        let hosts = hosts.iter().filter(|host| can_be_picked(host));
        let hosts = hosts.filter(|host| group_matches_tree(&host.group, name));
        let groups = groups.iter().map(|group| group.name.as_str());
        let groups = groups.filter(|group| are_all && group_matches_tree(group, name));
        Self {
            name,
            hosts: hosts.map(|host| host.id.as_str()).collect(),
            groups: groups.filter(|group| can_be_deleted(group)).collect(),
        }
    }
}

/// Those from `~/.ssh/config` are only looked at.
pub fn can_be_picked(host: &SshHostProfile) -> bool {
    !host.from_ssh_config
}

/// The group for the rest is always there.
pub fn can_be_deleted(group: &str) -> bool {
    group != DEFAULT_GROUP && group != SSH_CONFIG_GROUP
}

impl Picks {
    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty() && self.groups.is_empty()
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn has(&self, id: &str) -> bool {
        self.hosts.contains(id)
    }

    /// A host was clicked without being ticked.
    pub fn go_on_from(&mut self, id: &str) {
        self.last = Some(id.to_string());
    }

    pub fn toggle(&mut self, host: &SshHostProfile) {
        match self.hosts.remove(&host.id) {
            true => self.let_go_of(&host.group),
            false => {
                self.hosts.insert(host.id.clone());
            }
        }
        self.go_on_from(&host.id);
    }

    /// Ticks all from the host that was clicked last to this one, in the order of `list`.
    pub fn reach(&mut self, to: &str, list: &[SshHostProfile]) {
        let place = |id: &str| list.iter().position(|host| host.id == id);
        let Some(to_at) = place(to) else {
            return;
        };
        let from_at = self.last.as_deref().and_then(place);
        if from_at.is_none() {
            self.go_on_from(to);
        }
        let from_at = from_at.unwrap_or(to_at);
        let between = &list[from_at.min(to_at)..=from_at.max(to_at)];
        let ids = between.iter().map(|host| host.id.clone());
        self.hosts.extend(ids);
    }

    pub fn ticked(&self, branch: &Branch) -> Ticked {
        let hosts = branch.hosts.iter().filter(|id| self.hosts.contains(**id));
        let groups = branch.groups.iter();
        let groups = groups.filter(|name| self.groups.contains(**name));
        match hosts.count() + groups.count() {
            0 => Ticked::Nothing,
            n if n == branch.hosts.len() + branch.groups.len() => Ticked::All,
            _ => Ticked::Some,
        }
    }

    pub fn toggle_branch(&mut self, branch: &Branch) {
        let (hosts, groups) = (branch.hosts.iter(), branch.groups.iter());
        if self.ticked(branch) == Ticked::All {
            hosts.for_each(|id| {
                self.hosts.remove(*id);
            });
            groups.for_each(|name| {
                self.groups.remove(*name);
            });
            self.let_go_of(branch.name);
        } else {
            self.hosts.extend(hosts.map(|id| id.to_string()));
            self.groups.extend(groups.map(|name| name.to_string()));
        }
        self.last = None;
    }

    /// A group is no longer ticked as a whole when something in it is not.
    fn let_go_of(&mut self, group: &str) {
        self.groups.retain(|name| !group_matches_tree(group, name));
    }
}

/// `2 个分组、14 台主机`
pub fn how_many(hosts: usize, groups: usize) -> String {
    match (hosts, groups) {
        (hosts, 0) => format!("{hosts} 台主机"),
        (0, groups) => format!("{groups} 个分组"),
        (hosts, groups) => format!("{groups} 个分组、{hosts} 台主机"),
    }
}

impl WorkspaceView {
    /// Whether something is ticked in the list. Beside the terminal, a click connects to a host.
    pub(crate) fn is_picking(&self) -> bool {
        self.page == WorkspacePage::SshManager && !self.ssh_manager.picks.is_empty()
    }

    /// What is ticked and still there.
    fn picked(&self) -> (Vec<SshHostProfile>, Vec<String>) {
        let picks = &self.ssh_manager.picks;
        let store = self.host_store.read();
        let hosts = store.saved_hosts().iter();
        let groups = store.groups().iter().map(|group| &group.name);
        (
            hosts.filter(|host| picks.has(&host.id)).cloned().collect(),
            groups
                .filter(|name| picks.groups.contains(*name))
                .cloned()
                .collect(),
        )
    }

    /// A click on a host on the page for hosts. Returns whether it was one to tick it.
    pub(crate) fn pick_with_click(
        &mut self,
        host: &SshHostProfile,
        modifiers: &Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_meant = modifiers.shift || modifiers.secondary(cx);
        if !is_meant && self.ssh_manager.picks.is_empty() {
            return false;
        }
        if can_be_picked(host) && self.leaves_form_to_pick(cx) {
            let list = self.hosts_in_order();
            let picks = &mut self.ssh_manager.picks;
            match modifiers.shift {
                true => picks.reach(&host.id, &list),
                false => picks.toggle(host),
            }
        }
        cx.notify();
        true
    }

    /// Ticks one host, or takes the tick away.
    pub(crate) fn toggle_pick(&mut self, host: &SshHostProfile, cx: &mut Context<Self>) {
        if self.leaves_form_to_pick(cx) {
            self.ssh_manager.picks.toggle(host);
        }
        cx.notify();
    }

    /// Ticks a group with everything in it, or takes these ticks away. While the list is narrowed
    /// down, only what is on view.
    pub(crate) fn toggle_picked_group(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.leaves_form_to_pick(cx) {
            let hosts = self.filtered_hosts();
            let groups = self.host_store.read().groups().to_vec();
            let are_all = !self.ssh_manager.is_narrowed();
            let branch = Branch::new(name, &hosts, &groups, are_all);
            self.ssh_manager.picks.toggle_branch(&branch);
        }
        cx.notify();
    }

    fn pick_all(&mut self, cx: &mut Context<Self>) {
        if !self.leaves_form_to_pick(cx) {
            return;
        }
        let hosts = self.filtered_hosts();
        let groups = self.host_store.read().groups().to_vec();
        let are_all = !self.ssh_manager.is_narrowed();
        let picks = &mut self.ssh_manager.picks;
        let top = groups.iter().filter(|group| group.depth() == 0);
        for group in top {
            let branch = Branch::new(&group.name, &hosts, &groups, are_all);
            if picks.ticked(&branch) != Ticked::All {
                picks.toggle_branch(&branch);
            }
        }
        cx.notify();
    }

    /// The keys are for the list as long as something is ticked. What was typed into the form is not
    /// given up for that.
    fn leaves_form_to_pick(&mut self, cx: &mut Context<Self>) -> bool {
        let state = &self.ssh_manager;
        if state.pane != HostPane::Form {
            return true;
        }
        if state.form.has_changed_since(&state.opened_form) {
            self.remind_to_save_host(cx);
            return false;
        }
        self.leave_host_form(cx);
        true
    }

    /// Returns whether a key on the page for hosts was one for the ticked hosts, or for the one that
    /// is shown.
    pub(crate) fn key_for_picks(&mut self, ks: &Keystroke, cx: &mut Context<Self>) -> bool {
        let state = &mut self.ssh_manager;
        if state.pane == HostPane::Form {
            return false;
        }
        match ks.key.as_str() {
            "escape" if !state.picks.is_empty() => state.picks.clear(),
            "a" if ks.modifiers.secondary(cx) => self.pick_all(cx),
            "backspace" | "delete" if !state.picks.is_empty() => self.ask_to_delete_picked(cx),
            // For one that is only shown it takes more than a slip of the finger.
            "backspace" if !ks.modifiers.secondary(cx) => return false,
            "backspace" | "delete" if state.pane == HostPane::Info => {
                let shown = self.chosen_host().filter(can_be_picked);
                let Some(host) = shown else {
                    return false;
                };
                self.ask_first(ConfirmState::hosts(&[host], &[]), cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    pub(crate) fn ask_to_delete_picked(&mut self, cx: &mut Context<Self>) {
        match self.picked() {
            (hosts, groups) if hosts.is_empty() && groups.is_empty() => {
                self.ssh_manager.picks.clear();
                cx.notify();
            }
            (hosts, groups) => self.ask_first(ConfirmState::hosts(&hosts, &groups), cx),
        }
    }

    /// Deletes a group, and asks what is to become of the hosts in it.
    pub(crate) fn ask_to_delete_group(&mut self, name: &str, cx: &mut Context<Self>) {
        let (hosts, below) = {
            let store = self.host_store.read();
            let hosts = store.saved_hosts().iter();
            let hosts = hosts.filter(|host| group_matches_tree(&host.group, name));
            let groups = store.groups().iter();
            let below = groups.filter(|group| group.is_descendant_of(name));
            (hosts.cloned().collect::<Vec<_>>(), below.count())
        };
        match hosts.is_empty() {
            true => {
                let groups = HashSet::from([name.to_string()]);
                self.remove_hosts(&HashSet::new(), &groups, cx);
            }
            false => self.ask_first(ConfirmState::group(name, &hosts, below), cx),
        }
    }

    /// Hosts by their ids, and groups by their names.
    pub(crate) fn remove_hosts(
        &mut self,
        hosts: &HashSet<String>,
        groups: &HashSet<String>,
        cx: &mut Context<Self>,
    ) {
        let stays = |host: &&SshHostProfile| {
            let mut groups = groups.iter();
            !hosts.contains(&host.id) && groups.any(|name| group_matches_tree(&host.group, name))
        };
        let moved = self
            .host_store
            .read()
            .saved_hosts()
            .iter()
            .filter(stays)
            .count();
        let removed = self.host_store.write().remove(hosts, groups);
        match removed {
            Ok(0) if moved > 0 => {
                self.show_toast("已删除分组，里面的主机移到了上级分组或默认分组", cx);
            }
            Ok(count) => {
                self.show_toast(format!("已删除 {}", how_many(count, groups.len())), cx);
            }
            Err(err) => {
                self.show_toast(format!("删除失败：{err}"), cx);
                return;
            }
        }
        self.ssh_manager.picks.clear();
        self.ssh_manager.forget_deleted_groups(groups);
        for hid in hosts {
            let daemon = self.shared.tunnel_daemon.clone();
            let hid_owned = hid.clone();
            self.rt.spawn(async move {
                daemon.stop_host(&hid_owned).await;
            });
        }
        let shown = self.ssh_manager.selected_id.as_ref();
        if shown.is_some_and(|id| hosts.contains(id)) {
            self.show_another_host(cx);
        }
        cx.notify();
    }

    /// Below the list: how much is ticked, and what can be done with it.
    pub(crate) fn render_picks_bar(
        &self,
        is_wide: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.is_picking() {
            return None;
        }
        let theme = self.theme;
        let (hosts, groups) = self.picked();
        let count = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(12.0))
            .text_color(theme.text_command)
            .child(format!("已选 {}", how_many(hosts.len(), groups.len())));
        let all = ui::row_action(
            theme,
            "pick-all",
            "全选",
            cx.listener(|this, _, _, cx| this.pick_all(cx)),
        );
        let cancel = ui::secondary_btn(
            theme,
            "drop-picks",
            "取消",
            cx.listener(|this, _, _, cx| {
                this.ssh_manager.picks.clear();
                cx.notify();
            }),
        );
        let delete = ui::red_btn(
            theme,
            "delete-picked",
            Icons::TRASH,
            "删除",
            cx.listener(|this, _, _, cx| this.ask_to_delete_picked(cx)),
        );
        let line = || div().flex().items_center().gap_2();
        let bar = match is_wide {
            true => line().child(count).child(all).child(cancel).child(delete),
            false => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(line().child(count).child(all))
                .child(
                    line()
                        .child(cancel.flex_1().justify_center())
                        .child(delete.flex_1().justify_center()),
                ),
        };
        Some(bar.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modals::ConfirmedAction;

    fn host(name: &str, group: &str) -> SshHostProfile {
        let mut host = SshHostProfile::new(name, "10.0.0.1", "root");
        host.id = name.into();
        host.group = group.into();
        host
    }

    fn hosts() -> Vec<SshHostProfile> {
        [
            ("a", "默认分组"),
            ("b", "机房"),
            ("c", "机房/一柜"),
            ("d", "机房/一柜"),
            ("e", "机房二"),
        ]
        .map(|(name, group)| host(name, group))
        .to_vec()
    }

    fn groups() -> Vec<SshHostGroup> {
        let names = ["默认分组", "默认分组/旧", "机房", "机房/一柜", "机房二"];
        names
            .map(|name| SshHostGroup::new(name, "#268bd2", false))
            .to_vec()
    }

    fn sorted(names: &HashSet<String>) -> Vec<&str> {
        let mut names: Vec<_> = names.iter().map(String::as_str).collect();
        names.sort_unstable();
        names
    }

    fn state(picks: &Picks) -> (Vec<&str>, Vec<&str>) {
        (sorted(&picks.hosts), sorted(&picks.groups))
    }

    #[test]
    fn a_group_is_ticked_with_everything_in_it() {
        let (hosts, groups) = (hosts(), groups());
        let branch = |name| Branch::new(name, &hosts, &groups, true);
        let mut picks = Picks::default();
        picks.toggle_branch(&branch("机房"));
        let whole = (vec!["b", "c", "d"], vec!["机房", "机房/一柜"]);
        assert_eq!(state(&picks), whole);
        assert_eq!(picks.ticked(&branch("机房")), Ticked::All);
        assert_eq!(picks.ticked(&branch("机房/一柜")), Ticked::All);
        // It only begins with the same letters.
        assert_eq!(picks.ticked(&branch("机房二")), Ticked::Nothing);

        // Without one of its hosts, neither the group nor the one above it goes as a whole.
        picks.toggle(&hosts[3]);
        assert_eq!(state(&picks), (vec!["b", "c"], vec![]));
        assert_eq!(picks.ticked(&branch("机房")), Ticked::Some);
        // The host alone does not bring them back, a click on the group does.
        picks.toggle(&hosts[3]);
        assert_eq!(state(&picks), (vec!["b", "c", "d"], vec![]));
        assert_eq!(picks.ticked(&branch("机房")), Ticked::Some);
        picks.toggle_branch(&branch("机房"));
        assert_eq!(state(&picks), whole);

        // The same without one of the groups below.
        picks.toggle_branch(&branch("机房/一柜"));
        assert_eq!(state(&picks), (vec!["b"], vec![]));
        picks.toggle(&hosts[1]);
        assert!(picks.is_empty());
    }

    #[test]
    fn the_group_for_the_rest_stays() {
        let (hosts, groups) = (hosts(), groups());
        let rest = Branch::new(DEFAULT_GROUP, &hosts, &groups, true);
        let mut picks = Picks::default();
        picks.toggle_branch(&rest);
        assert_eq!(state(&picks), (vec!["a"], vec!["默认分组/旧"]));
        assert_eq!(picks.ticked(&rest), Ticked::All);
        picks.toggle_branch(&rest);
        assert!(picks.is_empty());
    }

    #[test]
    fn what_a_search_hides_is_not_ticked() {
        let (hosts, groups) = (hosts(), groups());
        let found = &hosts[2..3];
        let branch = Branch::new("机房", found, &groups, false);
        let mut picks = Picks::default();
        picks.toggle_branch(&branch);
        assert_eq!(state(&picks), (vec!["c"], vec![]));
        assert_eq!(picks.ticked(&branch), Ticked::All);
        let whole = Branch::new("机房", &hosts, &groups, true);
        assert_eq!(picks.ticked(&whole), Ticked::Some);
    }

    #[test]
    fn hosts_of_the_ssh_config_are_left_alone() {
        let mut hosts = hosts();
        hosts[1].from_ssh_config = true;
        let (groups, mut picks) = (groups(), Picks::default());
        picks.toggle_branch(&Branch::new("机房", &hosts, &groups, true));
        assert_eq!(state(&picks).0, ["c", "d"]);
        assert!(!can_be_deleted(SSH_CONFIG_GROUP) && !can_be_deleted(DEFAULT_GROUP));
    }

    #[test]
    fn a_range_goes_on_from_the_last_click() {
        let hosts = hosts();
        let mut picks = Picks::default();
        // There was none.
        picks.reach("c", &hosts);
        assert_eq!(state(&picks).0, ["c"]);
        picks.reach("e", &hosts);
        assert_eq!(state(&picks).0, ["c", "d", "e"]);
        // Also upwards, and still from the same one.
        picks.reach("b", &hosts);
        assert_eq!(state(&picks).0, ["b", "c", "d", "e"]);

        // From a host that was only looked at.
        let mut picks = Picks::default();
        picks.go_on_from("a");
        assert!(picks.is_empty());
        picks.reach("b", &hosts);
        assert_eq!(state(&picks).0, ["a", "b"]);
        // The last one is not on view any more.
        let mut picks = Picks::default();
        picks.go_on_from("a");
        picks.reach("d", &hosts[2..]);
        assert_eq!(state(&picks).0, ["d"]);
    }

    #[test]
    fn a_group_goes_with_its_hosts_or_without_them() {
        let removed = |action: &ConfirmedAction| match action {
            ConfirmedAction::RemoveHosts { hosts, groups } => {
                let names = |names| sorted(names).join(" ");
                (names(hosts), names(groups))
            }
            _ => panic!("something else"),
        };
        let inside = &hosts()[2..4];
        let asked = ConfirmState::group("机房/一柜", inside, 0);
        assert_eq!(asked.title, "删除分组「一柜」？");
        assert_eq!(asked.subjects, ["c  root@10.0.0.1", "d  root@10.0.0.1"]);
        assert!(asked.detail.contains("2 台主机") && asked.detail.contains("「机房」"));
        let both = ("c d".to_string(), "机房/一柜".to_string());
        assert_eq!(removed(&asked.action), both);
        let (_, instead) = asked.instead.expect("another way");
        assert_eq!(removed(&instead), (String::new(), both.1.clone()));
        // At the top there is only the group for the rest to go to.
        let asked = ConfirmState::group("机房", inside, 1);
        assert!(asked.detail.contains("1 个分组、2 台主机"));
        assert!(asked.detail.contains("「默认分组」"));

        let asked = ConfirmState::hosts(inside, &["机房/一柜".into()]);
        assert_eq!(asked.title, "删除 1 个分组、2 台主机？");
        assert_eq!(asked.subjects.len(), 3);
        assert_eq!(asked.subjects[0], "分组 机房 / 一柜");
        assert!(asked.instead.is_none());
        assert_eq!(removed(&asked.action), both);
        let asked = ConfirmState::hosts(&inside[..1], &[]);
        assert_eq!(asked.title, "删除主机「c」？");
        assert_eq!(asked.subjects, ["root@10.0.0.1"]);
    }

    #[test]
    fn says_how_many() {
        assert_eq!(how_many(14, 0), "14 台主机");
        assert_eq!(how_many(0, 2), "2 个分组");
        assert_eq!(how_many(14, 2), "2 个分组、14 台主机");
    }
}
