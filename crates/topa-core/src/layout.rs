//! 분할 레이아웃 모델.
//!
//! 화면은 분할 트리다. `Split` 은 같은 방향으로 자식 여러 개를 weight 비율로 나누고,
//! 말단 `Pane` 이 탭 목록을 가진다. 1열·2열·2x2 같은 프리셋은 이 트리를 만드는
//! 생성 함수일 뿐 별도 구조가 아니다.

use crate::vfs::Location;

pub type PaneId = u32;

/// 분할 방향. `Horizontal` 은 자식이 좌우로(열), `Vertical` 은 상하로(행) 놓인다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    /// 패널 안에서 겹치지 않는 번호. 탭 순서가 바뀌어도 같은 탭을 알아보는 데 쓴다.
    pub id: u32,
    pub location: Location,
    /// 뒤로 갈 곳(가장 가까운 곳이 끝). 새 위치로 옮기면 쌓이고, 앞으로 가기 목록은 비워진다.
    back: Vec<Location>,
    forward: Vec<Location>,
}

/// 방문 기록은 이만큼만 남긴다.
const HISTORY_LIMIT: usize = 100;

impl Tab {
    fn new(id: u32, location: Location) -> Self {
        Self { id, location, back: Vec::new(), forward: Vec::new() }
    }

    /// `location` 으로 이동하고 지금 위치를 뒤로 가기 목록에 쌓는다. 같은 위치면 아무것도 안 한다.
    pub fn go(&mut self, location: Location) {
        if self.location == location {
            return;
        }
        let from = std::mem::replace(&mut self.location, location);
        self.back.push(from);
        if self.back.len() > HISTORY_LIMIT {
            self.back.remove(0);
        }
        self.forward.clear();
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// 한 단계 뒤로. 옮겼으면 `true`.
    pub fn go_back(&mut self) -> bool {
        let Some(to) = self.back.pop() else { return false };
        self.forward.push(std::mem::replace(&mut self.location, to));
        true
    }

    /// 한 단계 앞으로. 옮겼으면 `true`.
    pub fn go_forward(&mut self) -> bool {
        let Some(to) = self.forward.pop() else { return false };
        self.back.push(std::mem::replace(&mut self.location, to));
        true
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pane {
    pub id: PaneId,
    pub tabs: Vec<Tab>,
    pub active: usize,
    next_tab: u32,
}

impl Pane {
    fn new(id: PaneId, location: Location) -> Self {
        Self { id, tabs: vec![Tab::new(0, location)], active: 0, next_tab: 1 }
    }

    fn make_tab(&mut self, location: Location) -> Tab {
        let tab = Tab::new(self.next_tab, location);
        self.next_tab += 1;
        tab
    }

    /// 탭 전체를 `locations` 로 바꾼다(앱을 다시 켤 때 되살리는 데 쓴다). 비어 있으면 무시한다.
    pub fn set_tabs(&mut self, locations: Vec<Location>, active: usize) {
        if locations.is_empty() {
            return;
        }
        self.tabs = locations.into_iter().map(|l| self.make_tab(l)).collect();
        self.active = active.min(self.tabs.len() - 1);
    }

    /// `from` 탭을 `to` 자리로 옮긴다. 활성이던 탭은 계속 활성이다.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let active_id = self.tabs[self.active].id;
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self.tabs.iter().position(|t| t.id == active_id).unwrap_or(0);
    }

    pub fn active_tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    /// 활성 탭 바로 뒤에 새 탭을 만들어 활성화하고, 그 위치를 돌려준다.
    pub fn add_tab(&mut self, location: Location) -> usize {
        let at = self.active + 1;
        let tab = self.make_tab(location);
        self.tabs.insert(at, tab);
        self.active = at;
        at
    }

    /// `index` 탭을 닫는다. 마지막 하나는 닫지 않는다. 닫았으면 `true`.
    /// 활성 탭을 닫으면 오른쪽(없으면 왼쪽) 탭이 활성이 된다.
    pub fn close_tab(&mut self, index: usize) -> bool {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        self.tabs.remove(index);
        if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        true
    }

    /// `index` 탭을 활성화한다. 범위를 벗어나면 무시하고 `false`.
    pub fn select_tab(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() {
            return false;
        }
        self.active = index;
        true
    }

    /// 활성 탭을 `delta` 만큼 옮긴다(끝에서 반대쪽으로 돌아온다).
    pub fn cycle_tab(&mut self, delta: isize) {
        let n = self.tabs.len() as isize;
        self.active = (self.active as isize + delta).rem_euclid(n) as usize;
    }
}

fn node_at<'a>(n: &'a LayoutNode, path: &[usize]) -> Option<&'a LayoutNode> {
    match path.split_first() {
        None => Some(n),
        Some((&i, rest)) => match n {
            LayoutNode::Split { children, .. } => node_at(&children.get(i)?.node, rest),
            LayoutNode::Pane(_) => None,
        },
    }
}

fn node_at_mut<'a>(n: &'a mut LayoutNode, path: &[usize]) -> Option<&'a mut LayoutNode> {
    match path.split_first() {
        None => Some(n),
        Some((&i, rest)) => match n {
            LayoutNode::Split { children, .. } => node_at_mut(&mut children.get_mut(i)?.node, rest),
            LayoutNode::Pane(_) => None,
        },
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Child {
    pub node: LayoutNode,
    pub weight: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LayoutNode {
    Split { axis: Axis, children: Vec<Child> },
    Pane(Pane),
}

/// 분할 트리와 포커스 상태.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    root: LayoutNode,
    focus: PaneId,
    previous_focus: Option<PaneId>,
    next_id: PaneId,
}

impl Layout {
    /// 패널 하나짜리 레이아웃.
    pub fn single(location: Location) -> Self {
        Self {
            root: LayoutNode::Pane(Pane::new(0, location)),
            focus: 0,
            previous_focus: None,
            next_id: 1,
        }
    }

    /// 같은 위치를 보는 패널 `n` 개를 좌우로 나란히 둔다. `n` 이 0 이면 1 로 본다.
    pub fn columns(n: usize, location: Location) -> Self {
        let mut layout = Self::single(location.clone());
        for _ in 1..n.max(1) {
            let last = *layout.pane_ids().last().expect("패널은 항상 하나 이상");
            layout.split(last, Axis::Horizontal, location.clone());
        }
        layout
    }

    /// 2x2 격자. 위아래 두 행, 각 행은 좌우 두 패널.
    pub fn grid_2x2(location: Location) -> Self {
        let mut layout = Self::columns(2, location.clone());
        let ids = layout.pane_ids();
        for id in ids {
            layout.split(id, Axis::Vertical, location.clone());
        }
        layout
    }

    /// 위아래로 쌓은 패널 `n` 개. `n` 이 0 이면 1 로 본다.
    pub fn rows(n: usize, location: Location) -> Self {
        let mut layout = Self::single(location.clone());
        for _ in 1..n.max(1) {
            let last = *layout.pane_ids().last().expect("패널은 항상 하나 이상");
            layout.split(last, Axis::Vertical, location.clone());
        }
        layout
    }

    /// 왼쪽에 큰 패널 하나, 오른쪽에 위아래 두 패널.
    pub fn main_left(location: Location) -> Self {
        let mut layout = Self::single(location.clone());
        let right = layout.split(0, Axis::Horizontal, location.clone()).expect("패널 0 은 존재");
        layout.split(right, Axis::Vertical, location);
        layout
    }

    /// 위에 큰 패널 하나, 아래에 좌우 두 패널.
    pub fn main_top(location: Location) -> Self {
        let mut layout = Self::single(location.clone());
        let bottom = layout.split(0, Axis::Vertical, location.clone()).expect("패널 0 은 존재");
        layout.split(bottom, Axis::Horizontal, location);
        layout
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        find_pane(&self.root, id)
    }

    /// 패널을 수정하기 위해 가져온다.
    pub fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        find_pane_mut(&mut self.root, id)
    }

    pub fn root(&self) -> &LayoutNode {
        &self.root
    }

    pub fn focus(&self) -> PaneId {
        self.focus
    }

    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut out = Vec::new();
        collect_ids(&self.root, &mut out);
        out
    }

    pub fn pane_count(&self) -> usize {
        self.pane_ids().len()
    }

    /// 포커스를 옮긴다. 없는 패널이면 무시하고 `false` 를 돌려준다.
    pub fn set_focus(&mut self, id: PaneId) -> bool {
        if !self.pane_ids().contains(&id) {
            return false;
        }
        if id != self.focus {
            self.previous_focus = Some(self.focus);
            self.focus = id;
        }
        true
    }

    /// 복사·이동의 대상 패널. 직전에 포커스했던 다른 패널, 없으면 아무 다른 패널.
    pub fn copy_target(&self) -> Option<PaneId> {
        let ids = self.pane_ids();
        self.previous_focus
            .filter(|p| *p != self.focus && ids.contains(p))
            .or_else(|| ids.into_iter().find(|p| *p != self.focus))
    }

    /// `target` 패널을 둘로 나눈다. 새 패널이 뒤쪽(오른쪽/아래)에 생기며 그 id 를 돌려준다.
    pub fn split(&mut self, target: PaneId, axis: Axis, location: Location) -> Option<PaneId> {
        let new_id = self.next_id;
        if split_pane(&mut self.root, target, axis, new_id, &location) {
            self.next_id += 1;
            Some(new_id)
        } else {
            None
        }
    }

    /// `path`(루트에서 자식 번호를 따라간 길)에 있는 분할의 자식 weight 들.
    pub fn split_weights(&self, path: &[usize]) -> Option<Vec<f32>> {
        match node_at(&self.root, path)? {
            LayoutNode::Split { children, .. } => Some(children.iter().map(|c| c.weight).collect()),
            LayoutNode::Pane(_) => None,
        }
    }

    /// 분할의 weight 들을 바꾼다. 개수가 맞지 않거나 분할이 아니면 `false`.
    pub fn set_split_weights(&mut self, path: &[usize], weights: &[f32]) -> bool {
        match node_at_mut(&mut self.root, path) {
            Some(LayoutNode::Split { children, .. }) if children.len() == weights.len() => {
                for (c, w) in children.iter_mut().zip(weights) {
                    c.weight = w.max(0.01);
                }
                true
            }
            _ => false,
        }
    }

    /// 패널을 닫는다. 마지막 하나는 닫지 않는다. 닫았으면 `true`.
    pub fn close(&mut self, id: PaneId) -> bool {
        if self.pane_count() <= 1 || !remove_pane(&mut self.root, id) {
            return false;
        }
        if self.previous_focus == Some(id) {
            self.previous_focus = None;
        }
        if self.focus == id {
            self.focus = self.previous_focus.take().unwrap_or_else(|| self.pane_ids()[0]);
        }
        true
    }
}

fn find_pane(node: &LayoutNode, id: PaneId) -> Option<&Pane> {
    match node {
        LayoutNode::Pane(p) => (p.id == id).then_some(p),
        LayoutNode::Split { children, .. } => children.iter().find_map(|c| find_pane(&c.node, id)),
    }
}

fn find_pane_mut(node: &mut LayoutNode, id: PaneId) -> Option<&mut Pane> {
    match node {
        LayoutNode::Pane(p) => (p.id == id).then_some(p),
        LayoutNode::Split { children, .. } => {
            children.iter_mut().find_map(|c| find_pane_mut(&mut c.node, id))
        }
    }
}

fn collect_ids(node: &LayoutNode, out: &mut Vec<PaneId>) {
    match node {
        LayoutNode::Pane(p) => out.push(p.id),
        LayoutNode::Split { children, .. } => {
            for c in children {
                collect_ids(&c.node, out);
            }
        }
    }
}

fn split_pane(
    node: &mut LayoutNode,
    target: PaneId,
    axis: Axis,
    new_id: PaneId,
    location: &Location,
) -> bool {
    if matches!(node, LayoutNode::Pane(p) if p.id == target) {
        let old = std::mem::replace(node, LayoutNode::Split { axis, children: Vec::new() });
        let new_pane = LayoutNode::Pane(Pane::new(new_id, location.clone()));
        if let LayoutNode::Split { children, .. } = node {
            children.push(Child { node: old, weight: 1.0 });
            children.push(Child { node: new_pane, weight: 1.0 });
        }
        return true;
    }
    match node {
        LayoutNode::Pane(_) => false,
        LayoutNode::Split { axis: parent_axis, children } => {
            // 부모와 같은 방향이면 중첩하지 않고 형제로 끼워 넣는다 (열 3개가 균등하도록).
            let direct = children
                .iter()
                .position(|c| matches!(&c.node, LayoutNode::Pane(p) if p.id == target));
            if let Some(i) = direct.filter(|_| *parent_axis == axis) {
                let new_pane = LayoutNode::Pane(Pane::new(new_id, location.clone()));
                children.insert(i + 1, Child { node: new_pane, weight: 1.0 });
                return true;
            }
            children.iter_mut().any(|c| split_pane(&mut c.node, target, axis, new_id, location))
        }
    }
}

fn remove_pane(node: &mut LayoutNode, id: PaneId) -> bool {
    let LayoutNode::Split { children, .. } = node else {
        return false;
    };
    let direct = children
        .iter()
        .position(|c| matches!(&c.node, LayoutNode::Pane(p) if p.id == id));
    let removed = if let Some(i) = direct {
        children.remove(i);
        true
    } else {
        children.iter_mut().any(|c| remove_pane(&mut c.node, id))
    };
    if removed && children.len() == 1 {
        let only = children.pop().expect("길이 1").node;
        *node = only;
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loc() -> Location {
        Location::local(".")
    }

    #[test]
    fn single_has_one_pane() {
        let l = Layout::single(loc());
        assert_eq!(l.pane_count(), 1);
        assert_eq!(l.copy_target(), None);
    }

    #[test]
    fn columns_and_grid_counts() {
        assert_eq!(Layout::columns(3, loc()).pane_count(), 3);
        assert_eq!(Layout::columns(0, loc()).pane_count(), 1);
        assert_eq!(Layout::grid_2x2(loc()).pane_count(), 4);
    }

    #[test]
    fn same_axis_split_is_flat_not_nested() {
        let l = Layout::columns(3, loc());
        let LayoutNode::Split { axis, children } = l.root() else { panic!() };
        assert_eq!(*axis, Axis::Horizontal);
        assert_eq!(children.len(), 3);
        assert!(children.iter().all(|c| matches!(c.node, LayoutNode::Pane(_))));
    }

    #[test]
    fn rows_and_asymmetric_presets() {
        assert_eq!(Layout::rows(2, loc()).pane_count(), 2);
        assert_eq!(Layout::main_left(loc()).pane_count(), 3);
        assert_eq!(Layout::main_top(loc()).pane_count(), 3);
    }

    #[test]
    fn split_weights_roundtrip() {
        let mut l = Layout::grid_2x2(loc());
        assert_eq!(l.split_weights(&[]).unwrap().len(), 2);
        assert!(l.set_split_weights(&[0], &[3.0, 1.0]));
        assert_eq!(l.split_weights(&[0]).unwrap(), vec![3.0, 1.0]);
        assert!(!l.set_split_weights(&[0], &[1.0]));
        assert!(l.split_weights(&[0, 0]).is_none());
    }

    #[test]
    fn pane_mut_changes_location() {
        let mut l = Layout::columns(2, loc());
        l.pane_mut(1).unwrap().tabs[0].location = Location::local("/tmp");
        assert!(l.pane_mut(7).is_none());
        let LayoutNode::Split { children, .. } = l.root() else { panic!() };
        let LayoutNode::Pane(p) = &children[1].node else { panic!() };
        assert_eq!(p.active_tab().location.path(), "/tmp");
    }

    #[test]
    fn split_adds_pane_and_unknown_target_fails() {
        let mut l = Layout::single(loc());
        let new = l.split(0, Axis::Horizontal, loc()).unwrap();
        assert_eq!(l.pane_count(), 2);
        assert!(l.pane_ids().contains(&new));
        assert_eq!(l.split(99, Axis::Vertical, loc()), None);
    }

    #[test]
    fn close_collapses_split_and_keeps_last() {
        let mut l = Layout::columns(2, loc());
        assert!(l.close(1));
        assert_eq!(l.pane_count(), 1);
        assert!(matches!(l.root(), LayoutNode::Pane(_)));
        assert!(!l.close(0));
    }

    #[test]
    fn copy_target_follows_previous_focus() {
        let mut l = Layout::columns(3, loc());
        assert!(l.set_focus(2));
        assert!(l.set_focus(1));
        assert_eq!(l.copy_target(), Some(2));
        assert!(l.close(2));
        assert_eq!(l.copy_target(), Some(0));
    }

    #[test]
    fn tabs_open_after_active_and_close_keep_a_valid_active() {
        let mut l = Layout::single(Location::local("/a"));
        let p = l.pane_mut(0).unwrap();
        assert_eq!(p.add_tab(Location::local("/b")), 1);
        assert_eq!(p.add_tab(Location::local("/c")), 2);
        assert_eq!(p.active_tab().location.path(), "/c");
        p.select_tab(0);
        assert_eq!(p.add_tab(Location::local("/d")), 1); // 활성 탭 바로 뒤
        let order: Vec<_> = p.tabs.iter().map(|t| t.location.path()).collect();
        assert_eq!(order, ["/a", "/d", "/b", "/c"]);

        // 활성 탭 왼쪽을 닫으면 같은 탭이 계속 활성이다.
        p.select_tab(2);
        assert!(p.close_tab(0));
        assert_eq!(p.active_tab().location.path(), "/b");
        // 맨 오른쪽 활성 탭을 닫으면 왼쪽으로 옮겨 간다.
        p.select_tab(p.tabs.len() - 1);
        assert!(p.close_tab(p.tabs.len() - 1));
        assert_eq!(p.active_tab().location.path(), "/b");
        // 마지막 하나는 닫히지 않고, 범위 밖 번호는 무시한다.
        assert!(p.close_tab(0));
        assert!(!p.close_tab(0));
        assert!(!p.select_tab(5));
        assert_eq!(p.tabs.len(), 1);
    }

    #[test]
    fn move_tab_keeps_active_tab_and_ids_stay_unique() {
        let mut l = Layout::single(Location::local("/a"));
        let p = l.pane_mut(0).unwrap();
        p.add_tab(Location::local("/b"));
        p.add_tab(Location::local("/c"));
        p.select_tab(1); // /b
        p.move_tab(0, 2); // /a 를 맨 뒤로
        let order: Vec<_> = p.tabs.iter().map(|t| t.location.path()).collect();
        assert_eq!(order, ["/b", "/c", "/a"]);
        assert_eq!(p.active_tab().location.path(), "/b");
        p.move_tab(1, 1);
        p.move_tab(9, 0);
        assert_eq!(p.tabs.len(), 3);
        let mut ids: Vec<_> = p.tabs.iter().map(|t| t.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 3);
        // 닫은 뒤 새로 만든 탭도 번호가 겹치지 않는다.
        p.close_tab(0);
        p.add_tab(Location::local("/d"));
        let mut ids: Vec<_> = p.tabs.iter().map(|t| t.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn cycle_tab_wraps_around() {
        let mut l = Layout::single(Location::local("/a"));
        let p = l.pane_mut(0).unwrap();
        p.add_tab(Location::local("/b"));
        p.add_tab(Location::local("/c"));
        p.cycle_tab(1);
        assert_eq!(p.active, 0);
        p.cycle_tab(-1);
        assert_eq!(p.active, 2);
    }

    #[test]
    fn closing_focused_pane_moves_focus() {
        let mut l = Layout::columns(2, loc());
        l.set_focus(1);
        assert!(l.close(1));
        assert_eq!(l.focus(), 0);
    }

    #[test]
    fn history_goes_back_and_forward_and_drops_forward_on_new_visit() {
        let l = |p: &str| Location::local(p);
        let mut tab = Tab::new(0, l("/a"));
        assert!(!tab.can_go_back() && !tab.can_go_forward());
        tab.go(l("/a")); // 같은 위치는 기록하지 않는다
        assert!(!tab.can_go_back());
        tab.go(l("/b"));
        tab.go(l("/c"));
        assert!(tab.go_back());
        assert_eq!(tab.location, l("/b"));
        assert!(tab.go_back());
        assert_eq!(tab.location, l("/a"));
        assert!(!tab.go_back());
        assert!(tab.go_forward());
        assert_eq!(tab.location, l("/b"));
        tab.go(l("/d")); // 새로 가면 앞으로 가기는 사라진다
        assert!(!tab.can_go_forward());
        assert!(tab.go_back());
        assert_eq!(tab.location, l("/b"));
    }

    #[test]
    fn history_is_capped() {
        let mut tab = Tab::new(0, Location::local("/0"));
        for i in 1..=(HISTORY_LIMIT + 20) {
            tab.go(Location::local(&format!("/{i}")));
        }
        let mut steps = 0;
        while tab.go_back() {
            steps += 1;
        }
        assert_eq!(steps, HISTORY_LIMIT);
    }
}
