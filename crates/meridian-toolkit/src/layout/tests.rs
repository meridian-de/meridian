mod boxes;
mod overflow;
mod scrolling;
mod text;

use meridian_text::Typesetter;

use crate::tree::{Node, Place};

fn laid_out<M>(view: impl Into<crate::View<M>>, width: f32, height: f32) -> Node<M> {
    let view = view.into();
    let mut node = Node::new(view);
    node.allocate(
        Place {
            x: 0.0,
            y: 0.0,
            width,
            height,
        },
        &mut Typesetter::default(),
    );
    node
}

fn places(node: &Node<()>) -> Vec<(f32, f32, f32, f32)> {
    node.children
        .iter()
        .map(|child| {
            (
                child.place.x,
                child.place.y,
                child.place.width,
                child.place.height,
            )
        })
        .collect()
}
