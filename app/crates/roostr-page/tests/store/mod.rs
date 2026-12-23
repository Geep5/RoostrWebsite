//! What the store does with a page's edits (`core/dag.odin`): the ops of `roostr-doc`, blocks put
//! to the side of another making rows and columns, and rows tidied after every edit.

use std::sync::atomic::{AtomicUsize, Ordering};

use roostr_core::types::{Block, BlockContent, LayoutContent, layout, pos};
use roostr_doc::{Op, Place, apply_op, parent_of, root_order};

fn is(block: &Block, style: u32) -> bool {
    block.content.layout.as_ref().is_some_and(|l| l.style == style)
}

fn list(id: String, style: u32, children_ids: Vec<String>) -> Block {
    let content = BlockContent { layout: Some(LayoutContent { style }), ..Default::default() };
    Block { id, content, children_ids, ..Default::default() }
}

pub fn apply(blocks: &mut Vec<Block>, ops: &[Op]) {
    static MADE: AtomicUsize = AtomicUsize::new(0);
    for op in ops {
        let n = MADE.fetch_add(1, Ordering::Relaxed);
        match op {
            Op::Insert { block, at } if matches!(at.position, pos::LEFT | pos::RIGHT) => {
                assert!(blocks.iter().any(|b| b.id == at.target), "beside {}, which is gone", at.target);
                blocks.push(block.clone());
                beside(blocks, &block.id, at, n);
            }
            Op::Move { id, to } if matches!(to.position, pos::LEFT | pos::RIGHT) => {
                assert!(blocks.iter().any(|b| b.id == to.target), "beside {}, which is gone", to.target);
                for block in blocks.iter_mut() {
                    block.children_ids.retain(|c| c != id);
                }
                beside(blocks, id, to, n);
            }
            _ => {
                let named = match op {
                    Op::Insert { at, .. } => &at.target,
                    Op::Move { id, .. } | Op::Remove { id } | Op::Content { id, .. } | Op::Attrs { id, .. } => id,
                };
                assert!(named.is_empty() || blocks.iter().any(|b| b.id == *named), "{op:?} names what is gone");
                if let Op::Move { to, .. } = op {
                    assert!(blocks.iter().any(|b| b.id == to.target), "{op:?} goes where nothing is");
                }
                apply_op(blocks, op);
            }
        }
        tidy(blocks);
    }
}

fn beside(blocks: &mut Vec<Block>, id: &str, at: &Place, n: usize) {
    let column = parent_of(blocks, &at.target).filter(|p| is(p, layout::COLUMN)).map(|p| p.id.clone());
    let made = format!("cd-{n}");
    let (row, column) = match column {
        Some(column) => (parent_of(blocks, &column).unwrap().id.clone(), column),
        None => {
            let (row, column) = (format!("r-{n}"), format!("ct-{n}"));
            let parent = parent_of(blocks, &at.target).map(|p| p.id.clone());
            let place = blocks.iter().position(|b| b.id == at.target).unwrap();
            if let Some(parent) = parent {
                let parent = blocks.iter_mut().find(|b| b.id == parent).unwrap();
                parent.children_ids.iter_mut().filter(|c| **c == at.target).for_each(|c| *c = row.clone());
            }
            blocks.insert(place, list(row.clone(), layout::ROW, vec![column.clone()]));
            blocks.push(list(column.clone(), layout::COLUMN, vec![at.target.clone()]));
            (row, column)
        }
    };
    blocks.push(list(made.clone(), layout::COLUMN, vec![id.to_owned()]));
    let row = blocks.iter_mut().find(|b| b.id == row).unwrap();
    let i = row.children_ids.iter().position(|c| *c == column).unwrap();
    row.children_ids.insert(i + usize::from(at.position == pos::RIGHT), made);
}

fn tidy(blocks: &mut Vec<Block>) {
    loop {
        let bare = |b: &&Block| (is(b, layout::ROW) || is(b, layout::COLUMN)) && b.children_ids.is_empty();
        if let Some(id) = blocks.iter().find(bare).map(|b| b.id.clone()) {
            blocks.retain(|b| b.id != id);
            blocks.iter_mut().for_each(|b| b.children_ids.retain(|c| *c != id));
            continue;
        }
        let Some(row) = blocks.iter().find(|b| is(b, layout::ROW) && b.children_ids.len() == 1).cloned() else { return };
        let column = blocks.iter().find(|b| b.id == row.children_ids[0]).unwrap().clone();
        if let Some(parent) = parent_of(blocks, &row.id).map(|p| p.id.clone()) {
            let parent = blocks.iter_mut().find(|b| b.id == parent).unwrap();
            let i = parent.children_ids.iter().position(|c| *c == row.id).unwrap();
            parent.children_ids.splice(i..=i, column.children_ids.iter().cloned());
        } else {
            // The order of the page's roots is the order of the list.
            let roots = root_order(blocks);
            let i = roots.iter().position(|r| *r == row.id).unwrap();
            let order: Vec<String> =
                roots[..i].iter().chain(&column.children_ids).chain(&roots[i + 1..]).cloned().collect();
            let (mut first, rest): (Vec<Block>, Vec<Block>) =
                std::mem::take(blocks).into_iter().partition(|b| order.contains(&b.id));
            first.sort_by_key(|b| order.iter().position(|o| *o == b.id));
            *blocks = first.into_iter().chain(rest).collect();
        }
        blocks.retain(|b| b.id != row.id && b.id != column.id);
    }
}
