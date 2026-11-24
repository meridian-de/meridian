//! A canvas' nodes as its edits leave them, kept whole: every node in at
//! most one group, no group in itself, every id it is given one it holds.

use std::collections::hash_map::Entry;

use foldhash::{HashMap, HashMapExt, HashSet, HashSetExt};

use crate::{Animation, Channel, Curve, Edit, NodeData, NodeId, limits};

/// An edit that would break the tree, or go past what it may hold.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    #[error("node {0} does not exist")]
    Missing(u32),
    #[error("node {0} was given values of another kind than it is")]
    Kind(u32),
    #[error("node {0} is not a group")]
    NotGroup(u32),
    #[error("node {0} is in another group")]
    InAnother(u32),
    #[error("node {0} would be in itself")]
    InItself(u32),
    #[error("node {0} is the root")]
    Root(u32),
    #[error("node {0} is in a group")]
    RootInGroup(u32),
    #[error("node {0} is listed twice")]
    Twice(u32),
    #[error("group {0} is nested too deep to be given children")]
    TooDeep(u32),
    #[error("the canvas holds as many nodes as it may")]
    TooMany,
    #[error("node {0} has no channel of that kind")]
    Channel(u32),
}

/// What applying an edit means for animations, for whoever runs them.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// An animation starts, from `from` where none runs on the channel.
    Animate {
        animation: Animation,
        from: [f32; 4],
    },
    /// The channel was set to another value: an animation on it ends.
    Set { node: NodeId, channel: Channel },
    /// The node is gone, its animations with it.
    Destroyed(NodeId),
}

/// A node, with what its keeper attaches to it.
#[derive(Debug)]
pub struct Node<A> {
    pub data: NodeData,
    parent: Option<NodeId>,
    children: Vec<NodeId>,
    changed: u64,
    pub attached: A,
}

impl<A> Node<A> {
    /// A group's children, in the order they are drawn.
    pub fn children(&self) -> &[NodeId] {
        &self.children
    }

    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }

    /// How many edits the tree had taken when this node, or anything in
    /// it, last changed: what is worked out from it holds while this stays.
    pub fn changed(&self) -> u64 {
        self.changed
    }
}

#[derive(Debug)]
pub struct Tree<A = ()> {
    nodes: HashMap<NodeId, Node<A>>,
    root: Option<NodeId>,
    size: (u32, u32),
    edits: u64,
}

impl<A> Default for Tree<A> {
    fn default() -> Self {
        Self {
            nodes: HashMap::new(),
            root: None,
            size: (0, 0),
            edits: 0,
        }
    }
}

impl<A: Default> Tree<A> {
    /// Applies `edit`, telling `effects` what it means for animations.
    ///
    /// # Errors
    /// When the edit would break the tree; it then changes nothing.
    pub fn apply(&mut self, edit: Edit, effects: &mut Vec<Effect>) -> Result<(), Invalid> {
        let changed = match &edit {
            Edit::Node { id, .. } => Some(*id),
            Edit::Animate(animation) => Some(animation.node),
            Edit::Children { group, .. } => Some(*group),
            Edit::Destroy(id) => self.nodes.get(id).and_then(|node| node.parent),
            Edit::Size { .. } | Edit::Root(_) => None,
        };
        match edit {
            Edit::Size { width, height } => self.size = (width, height),
            Edit::Root(root) => {
                if let Some(id) = root
                    && self.get(id)?.parent.is_some()
                {
                    return Err(Invalid::RootInGroup(id.0.get()));
                }
                self.root = root;
            }
            Edit::Node { id, node } => self.set(id, node, effects)?,
            Edit::Children { group, children } => self.set_children(group, children)?,
            Edit::Destroy(id) => self.destroy(id, effects)?,
            Edit::Animate(animation) => self.animate(animation, effects)?,
        }
        self.edits += 1;
        let mut at = changed;
        while let Some(node) = at.and_then(|id| self.nodes.get_mut(&id)) {
            node.changed = self.edits;
            at = node.parent;
        }
        Ok(())
    }

    fn set(
        &mut self,
        id: NodeId,
        data: NodeData,
        effects: &mut Vec<Effect>,
    ) -> Result<(), Invalid> {
        let count = self.nodes.len();
        match self.nodes.entry(id) {
            Entry::Occupied(mut entry) => {
                let node = entry.get_mut();
                if std::mem::discriminant(&node.data) != std::mem::discriminant(&data) {
                    return Err(Invalid::Kind(id.0.get()));
                }
                for channel in CHANNELS {
                    let (Some(was), Some(is)) = (node.data.channel(channel), data.channel(channel))
                    else {
                        continue;
                    };
                    if was.map(f32::to_bits) != is.map(f32::to_bits) {
                        effects.push(Effect::Set { node: id, channel });
                    }
                }
                node.data = data;
            }
            Entry::Vacant(entry) => {
                if count >= limits::NODES {
                    return Err(Invalid::TooMany);
                }
                entry.insert(Node {
                    data,
                    parent: None,
                    children: Vec::new(),
                    changed: 0,
                    attached: A::default(),
                });
            }
        }
        Ok(())
    }

    fn set_children(&mut self, group: NodeId, children: Vec<NodeId>) -> Result<(), Invalid> {
        if !matches!(self.get(group)?.data, NodeData::Group(_)) {
            return Err(Invalid::NotGroup(group.0.get()));
        }
        // The group's own groups up to the top, to keep it out of itself;
        // bounded, so that no edit walks the whole tree.
        let mut above = Vec::new();
        let mut at = Some(group);
        while let Some(id) = at {
            if above.len() == limits::DEPTH {
                return Err(Invalid::TooDeep(group.0.get()));
            }
            above.push(id);
            at = self.nodes[&id].parent;
        }
        let mut listed = HashSet::with_capacity(children.len());
        for &child in &children {
            let node = self.get(child)?;
            if !listed.insert(child) {
                return Err(Invalid::Twice(child.0.get()));
            }
            if Some(child) == self.root {
                return Err(Invalid::Root(child.0.get()));
            }
            if above.contains(&child) {
                return Err(Invalid::InItself(child.0.get()));
            }
            if node.parent.is_some_and(|parent| parent != group) {
                return Err(Invalid::InAnother(child.0.get()));
            }
        }
        let had = std::mem::take(&mut self.nodes.get_mut(&group).expect("the group").children);
        for child in had {
            if !listed.contains(&child) {
                self.nodes.get_mut(&child).expect("a child").parent = None;
            }
        }
        for &child in &children {
            self.nodes.get_mut(&child).expect("a child").parent = Some(group);
        }
        self.nodes.get_mut(&group).expect("the group").children = children;
        Ok(())
    }

    fn destroy(&mut self, id: NodeId, effects: &mut Vec<Effect>) -> Result<(), Invalid> {
        let node = self.nodes.remove(&id).ok_or(Invalid::Missing(id.0.get()))?;
        if let Some(parent) = node.parent {
            let siblings = &mut self.nodes.get_mut(&parent).expect("the parent").children;
            siblings.retain(|&sibling| sibling != id);
        }
        for child in node.children {
            self.nodes.get_mut(&child).expect("a child").parent = None;
        }
        if self.root == Some(id) {
            self.root = None;
        }
        effects.push(Effect::Destroyed(id));
        Ok(())
    }

    fn animate(&mut self, animation: Animation, effects: &mut Vec<Effect>) -> Result<(), Invalid> {
        let id = animation.node;
        let node = self
            .nodes
            .get_mut(&id)
            .ok_or(Invalid::Missing(id.0.get()))?;
        let from = node
            .data
            .channel(animation.channel)
            .ok_or(Invalid::Channel(id.0.get()))?;
        if !matches!(animation.curve, Curve::Driven { .. }) {
            node.data.set_channel(animation.channel, animation.target);
        }
        effects.push(Effect::Animate { animation, from });
        Ok(())
    }
}

impl<A> Tree<A> {
    /// # Errors
    /// When the tree holds no such node.
    pub fn get(&self, id: NodeId) -> Result<&Node<A>, Invalid> {
        self.nodes.get(&id).ok_or(Invalid::Missing(id.0.get()))
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node<A>> {
        self.nodes.get_mut(&id)
    }

    pub fn root(&self) -> Option<NodeId> {
        self.root
    }

    /// The surface's size, in logical pixels.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn nodes(&self) -> impl Iterator<Item = (NodeId, &Node<A>)> {
        self.nodes.iter().map(|(&id, node)| (id, node))
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
}

const CHANNELS: [Channel; 6] = [
    Channel::Translation,
    Channel::Scale,
    Channel::Turn,
    Channel::Opacity,
    Channel::Bounds,
    Channel::Color,
];

impl NodeData {
    /// The values of its channel, the rest 0, if it has the channel.
    pub fn channel(&self, channel: Channel) -> Option<[f32; 4]> {
        let rect = |rect: &crate::Rect| [rect.x, rect.y, rect.width, rect.height];
        Some(match (self, channel) {
            (NodeData::Group(group), Channel::Translation) => {
                [group.translation.x, group.translation.y, 0.0, 0.0]
            }
            (NodeData::Group(group), Channel::Scale) => [group.scale.x, group.scale.y, 0.0, 0.0],
            (NodeData::Group(group), Channel::Turn) => [group.turn, 0.0, 0.0, 0.0],
            (NodeData::Group(group), Channel::Opacity) => [group.opacity, 0.0, 0.0, 0.0],
            (NodeData::Glass(glass), Channel::Opacity) => [glass.opacity, 0.0, 0.0, 0.0],
            (NodeData::Group(group), Channel::Bounds) => rect(&group.clip.as_ref()?.rect),
            (NodeData::Rectangle(shape), Channel::Bounds) => rect(&shape.rect),
            (NodeData::Shadow(shadow), Channel::Bounds) => rect(&shadow.rect),
            (NodeData::Glass(glass), Channel::Bounds) => rect(&glass.rect),
            (NodeData::Icon(icon), Channel::Bounds) => rect(&icon.rect),
            (NodeData::Image(image), Channel::Bounds) => rect(&image.rect),
            (NodeData::Spinner(spinner), Channel::Bounds) => rect(&spinner.rect),
            (NodeData::Rectangle(shape), Channel::Color) => shape.color,
            (NodeData::Shadow(shadow), Channel::Color) => shadow.color,
            (NodeData::Text(text), Channel::Color) => text.color,
            (NodeData::Icon(icon), Channel::Color) => icon.palette[0],
            (NodeData::Spinner(spinner), Channel::Color) => spinner.color,
            _ => return None,
        })
    }

    /// Sets its channel to `values`, as [`NodeData::channel`] gives them; one
    /// it does not have is left alone.
    pub fn set_channel(&mut self, channel: Channel, values: [f32; 4]) {
        let [a, b, c, d] = values;
        let set_rect = |rect: &mut crate::Rect| {
            *rect = crate::Rect {
                x: a,
                y: b,
                width: c,
                height: d,
            };
        };
        match (self, channel) {
            (NodeData::Group(group), Channel::Translation) => {
                group.translation = crate::Point { x: a, y: b };
            }
            (NodeData::Group(group), Channel::Scale) => group.scale = crate::Point { x: a, y: b },
            (NodeData::Group(group), Channel::Turn) => group.turn = a,
            (NodeData::Group(group), Channel::Opacity) => group.opacity = a,
            (NodeData::Glass(glass), Channel::Opacity) => glass.opacity = a,
            (NodeData::Group(group), Channel::Bounds) => {
                if let Some(clip) = &mut group.clip {
                    set_rect(&mut clip.rect);
                }
            }
            (NodeData::Rectangle(shape), Channel::Bounds) => set_rect(&mut shape.rect),
            (NodeData::Shadow(shadow), Channel::Bounds) => set_rect(&mut shadow.rect),
            (NodeData::Glass(glass), Channel::Bounds) => set_rect(&mut glass.rect),
            (NodeData::Icon(icon), Channel::Bounds) => set_rect(&mut icon.rect),
            (NodeData::Image(image), Channel::Bounds) => set_rect(&mut image.rect),
            (NodeData::Spinner(spinner), Channel::Bounds) => set_rect(&mut spinner.rect),
            (NodeData::Rectangle(shape), Channel::Color) => shape.color = values,
            (NodeData::Shadow(shadow), Channel::Color) => shadow.color = values,
            (NodeData::Text(text), Channel::Color) => text.color = values,
            (NodeData::Icon(icon), Channel::Color) => icon.palette[0] = values,
            (NodeData::Spinner(spinner), Channel::Color) => spinner.color = values,
            _ => {}
        }
    }
}
