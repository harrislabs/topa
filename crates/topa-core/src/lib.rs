//! topa 의 핵심 모델. GUI·OS 에 의존하지 않는 순수 로직만 둔다.

pub mod layout;
pub mod vfs;

pub use layout::{Axis, Child, Layout, LayoutNode, Pane, PaneId, Tab};
pub use vfs::{Entry, EntryKind, Location, Vfs, VfsError, VfsRegistry};
