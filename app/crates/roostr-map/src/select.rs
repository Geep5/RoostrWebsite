//! What is selected in the graph and what that lights up, and how the view maps to it.

use std::collections::HashMap;

use crate::model::{GraphObject, GraphProperty, SchemaGraph};

/// Object dot radius (world units).
pub const DOT_R: f64 = 4.3;

/// What is hovered or pinned: a type, a property (by key), or one object of a type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Sel {
    Type(usize),
    Prop(String),
    Obj(usize, usize),
}

/// A graph plus its lookups.
pub struct Built {
    pub g: SchemaGraph,
    /// Every object in the graph by id, with its type: where a connection line ends.
    pub obj_index: HashMap<String, (usize, usize)>,
    prop_ix: HashMap<String, usize>,
}

impl Built {
    pub fn new(g: SchemaGraph) -> Self {
        let mut obj_index = HashMap::new();
        for t in &g.types {
            for (j, o) in t.objects.iter().enumerate() {
                obj_index.entry(o.id.clone()).or_insert((t.index, j));
            }
        }
        let prop_ix = g
            .props
            .iter()
            .enumerate()
            .map(|(i, p)| (p.key.clone(), i))
            .collect();
        Self {
            g,
            obj_index,
            prop_ix,
        }
    }

    pub fn prop_index(&self, key: &str) -> Option<usize> {
        self.prop_ix.get(key).copied()
    }

    pub fn object(&self, t: usize, j: usize) -> &GraphObject {
        &self.g.types[t].objects[j]
    }

    /// The selection's derived pieces (`selType`, `selProp`, `selObj`, `selLinks`).
    pub fn derive(&self, sel: Option<&Sel>) -> Derived {
        let sel_type = match sel {
            Some(Sel::Type(t)) | Some(Sel::Obj(t, _)) => {
                Some(*t).filter(|t| *t < self.g.types.len())
            }
            _ => None,
        };
        let sel_prop = match sel {
            Some(Sel::Prop(key)) => self.prop_index(key),
            _ => None,
        };
        let sel_obj = match (sel, sel_type) {
            (Some(Sel::Obj(_, j)), Some(t)) => {
                Some(*j).filter(|j| *j < self.g.types[t].objects.len())
            }
            _ => None,
        };
        let (mut out, mut inc) = (Vec::new(), Vec::new());
        if let (Some(t), Some(j)) = (sel_type, sel_obj) {
            let o = self.object(t, j);
            out = o
                .links
                .iter()
                .filter_map(|id| self.obj_index.get(id).copied())
                .collect();
            for ty in &self.g.types {
                for (k, other) in ty.objects.iter().enumerate() {
                    if (ty.index, k) != (t, j) && other.links.contains(&o.id) {
                        inc.push((ty.index, k));
                    }
                }
            }
        }
        Derived {
            any: sel.is_some(),
            sel: sel.cloned(),
            sel_type,
            sel_prop,
            sel_obj,
            out,
            inc,
        }
    }
}

/// The selection as the page derives it.
#[derive(Clone, Default)]
pub struct Derived {
    /// Something is hovered or pinned (`!!sel`).
    pub any: bool,
    pub sel: Option<Sel>,
    pub sel_type: Option<usize>,
    /// Index into `props`.
    pub sel_prop: Option<usize>,
    /// Object index within `sel_type`.
    pub sel_obj: Option<usize>,
    /// The selected object's connections: what it points at, and what points at it.
    pub out: Vec<(usize, usize)>,
    pub inc: Vec<(usize, usize)>,
}

impl Derived {
    pub fn type_on(&self, b: &Built, t: usize) -> bool {
        if !self.any {
            return true;
        }
        match (self.sel_type, self.sel_prop) {
            (Some(st), _) => st == t,
            (None, Some(p)) => b.g.props[p].users.contains(&t),
            _ => false,
        }
    }

    pub fn prop_on(&self, b: &Built, p: usize) -> bool {
        if !self.any {
            return true;
        }
        let key = &b.g.props[p].key;
        match (self.sel_type, self.sel_obj) {
            (Some(t), Some(j)) => b.object(t, j).held.contains(key),
            (Some(t), None) => b.g.types[t].uses(key),
            _ => self.sel_prop == Some(p),
        }
    }

    /// `!!selType && !selType.usage.has(p.key)`.
    pub fn prop_idle(&self, b: &Built, p: usize) -> bool {
        self.sel_type
            .is_some_and(|t| !b.g.types[t].uses(&b.g.props[p].key))
    }

    pub fn sel_obj_ref<'a>(&self, b: &'a Built) -> Option<&'a GraphObject> {
        Some(b.object(self.sel_type?, self.sel_obj?))
    }
}

pub fn prop_radius(p: &GraphProperty) -> f64 {
    4. + (p.users.len() as f64).sqrt() * 2.4
}

/// World → screen: `translate(x, y) scale(s)`, relative to the stage's top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub s: f64,
    pub x: f64,
    pub y: f64,
}

impl View {
    /// Where world point (x, y) shows on the stage.
    pub fn project(&self, x: f64, y: f64) -> (f64, f64) {
        (self.x + x * self.s, self.y + y * self.s)
    }

    /// The world point under stage point (x, y).
    pub fn world(&self, x: f64, y: f64) -> (f64, f64) {
        ((x - self.x) / self.s, (y - self.y) / self.s)
    }
}

/// Layer opacities for a scale (`applyView`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layers {
    pub far: f64,
    pub schema: f64,
    pub obj: f64,
    pub schema_labels: f64,
}

impl Layers {
    pub fn at(s: f64) -> Self {
        let ramp = |a: f64, b: f64| ((s - a) / (b - a)).clamp(0., 1.);
        let schema = ramp(0.36, 0.52);
        let obj = ramp(1.4, 1.9);
        Self {
            far: 1. - schema,
            schema,
            obj,
            schema_labels: schema * (1. - obj * 0.35),
        }
    }
}
