//! 通过偏好页实际提供的动作回放交互，不依赖 SDK 内部生成的动作名。
use crate::prefs::page;
use island_core::prefs::{ActionId, EntityItem, PrefsNode, PrefsPage, SettingValue};
use island_script::PrefsSession;
use std::sync::Arc;

pub fn rows(p: &PrefsPage) -> &[PrefsNode] {
    p.subview
        .as_ref()
        .map_or(&p.tabs[0].children, |v| &v.children)
}

#[track_caller]
pub fn press(s: &PrefsSession, p: &PrefsPage, label: &str) {
    let buttons = rows(p).iter().flat_map(|node| match node.content() {
        PrefsNode::Section { actions, .. } => actions.as_slice(),
        PrefsNode::Action(a) => std::slice::from_ref(a),
        _ => &[],
    });
    let footer = p.subview.iter().flat_map(|v| &v.footer_actions);
    let action = buttons
        .chain(footer)
        .find(|a| a.label == label)
        .unwrap_or_else(|| panic!("缺少按钮：{label}"));
    assert!(!action.disabled && !action.loading);
    assert!(s.action(action.on_click.clone(), None));
}

pub fn input<'a>(nodes: &'a [PrefsNode], name: &str) -> Option<(&'a PrefsNode, &'a ActionId)> {
    nodes.iter().find_map(|node| match node.content() {
        PrefsNode::Input {
            label: Some(label),
            on_change,
            ..
        }
        | PrefsNode::SecretInput {
            label, on_change, ..
        } if label == name => Some((node, on_change)),
        _ => None,
    })
}

#[track_caller]
pub fn change(
    s: &PrefsSession,
    nodes: &[PrefsNode],
    label: &str,
    value: SettingValue,
) -> Arc<PrefsPage> {
    let (node, action) = input(nodes, label).unwrap_or_else(|| panic!("缺少输入项：{label}"));
    assert!(!node.disabled(), "输入项已禁用：{label}");
    assert!(s.action(action.clone(), Some(value)));
    page(s)
}

pub fn notice(nodes: &[PrefsNode], text: &str) -> bool {
    nodes
        .iter()
        .any(|n| matches!(n.content(), PrefsNode::Callout { title, .. } if title.contains(text)))
}

pub fn section(p: &PrefsPage) -> &[PrefsNode] {
    rows(p)
        .iter()
        .find_map(|node| match node.content() {
            PrefsNode::Section { children, .. } => Some(children.as_slice()),
            _ => None,
        })
        .expect("缺少分节")
}

pub fn collection(p: &PrefsPage) -> (&[EntityItem], Option<ActionId>) {
    match section(p).last().unwrap().content() {
        PrefsNode::Collection {
            items, on_reorder, ..
        } => (items, on_reorder.clone()),
        _ => panic!("缺少实体列表"),
    }
}
