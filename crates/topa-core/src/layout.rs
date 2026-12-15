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
    pub location: Location,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pane {
    pub id: PaneId,
    pub tabs: Vec<Tab>,
    pub active: usize,
}

impl Pane {
    fn new(id: PaneId, location: Location) -> Self {
        Self { id, tabs: vec![Tab { location }], active: 0 }
    }

    pub fn active_tab(&self) -> &Tab {
        &self.tabs[self.active]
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
    fn closing_focused_pane_moves_focus() {
        let mut l = Layout::columns(2, loc());
        l.set_focus(1);
        assert!(l.close(1));
        assert_eq!(l.focus(), 0);
    }
}
