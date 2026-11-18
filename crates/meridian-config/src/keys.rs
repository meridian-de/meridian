use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    ops::RangeInclusive,
};

use toml::Value;

/// What each key of a group holds, says and allows, derived with
/// `#[derive(Keys)]`.
pub trait Keys {
    fn keys() -> Vec<Key>;
}

/// What a value of a type is, for a person reading about a key.
pub trait Described {
    fn shape() -> Shape;
}

/// A key of a group.
#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    pub name: &'static str,
    /// What it sets, on one line.
    pub description: &'static str,
    pub shape: Shape,
    pub limit: Limit,
}

/// What a key's value is.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Switch,
    Whole,
    Number,
    Text,
    /// One of these words.
    Choice(&'static [&'static str]),
    List(Box<Shape>),
    /// Two values, written as a list of two.
    Pair(Box<Shape>, Box<Shape>),
    /// A value, or none set.
    Optional(Box<Shape>),
    Table,
    /// A value of more than one kind.
    Value,
}

/// How far a key's value goes.
#[derive(Debug, Clone, PartialEq)]
pub enum Limit {
    None,
    Range {
        least: f64,
        most: f64,
    },
    /// At most so many items in a list.
    Items(usize),
    /// Text among these.
    OneOf(&'static [&'static str]),
}

impl Limit {
    pub fn range<T: Copy + Into<f64>>(range: RangeInclusive<T>) -> Self {
        Self::Range {
            least: (*range.start()).into(),
            most: (*range.end()).into(),
        }
    }

    pub(crate) fn refuses(&self, value: &Value) -> Option<String> {
        let within = match (self, value) {
            (Self::Range { least, most }, Value::Integer(number)) => {
                (*least..=*most).contains(&(*number as f64))
            }
            (Self::Range { least, most }, Value::Float(number)) => {
                (*least..=*most).contains(number)
            }
            (Self::Items(most), Value::Array(items)) => items.len() <= *most,
            (Self::OneOf(words), Value::String(word)) => words.contains(&word.as_str()),
            _ => true,
        };
        (!within).then(|| format!("it is {self}"))
    }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => write!(f, "any"),
            Self::Range { least, most } => write!(f, "from {least} to {most}"),
            Self::Items(most) => write!(f, "at most {most} long"),
            Self::OneOf(words) => write!(f, "one of {}", words.join(", ")),
        }
    }
}

impl fmt::Display for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Switch => write!(f, "true or false"),
            Self::Whole => write!(f, "a whole number"),
            Self::Number => write!(f, "a number"),
            Self::Text => write!(f, "text"),
            Self::Choice(words) => write!(f, "one of {}", words.join(", ")),
            Self::List(item) => write!(f, "a list of: {item}"),
            Self::Pair(first, second) => write!(f, "a pair of {first} and {second}"),
            Self::Optional(inner) => write!(f, "{inner}, or not set"),
            Self::Table => write!(f, "a table"),
            Self::Value => write!(f, "a value"),
        }
    }
}

pub(crate) fn refused(keys: &[Key], name: &str, value: &Value) -> Option<String> {
    keys.iter()
        .find(|key| key.name == name)
        .and_then(|key| key.limit.refuses(value))
}

macro_rules! described {
    ($shape:expr => $($ty:ty),*) => {
        $(impl Described for $ty {
            fn shape() -> Shape {
                $shape
            }
        })*
    };
}

described!(Shape::Switch => bool);
described!(Shape::Whole => u8, u16, u32, u64, usize, i8, i16, i32, i64);
described!(Shape::Number => f32, f64);
described!(Shape::Text => String);

impl<T: Described> Described for Vec<T> {
    fn shape() -> Shape {
        Shape::List(Box::new(T::shape()))
    }
}

impl<A: Described, B: Described> Described for (A, B) {
    fn shape() -> Shape {
        Shape::Pair(Box::new(A::shape()), Box::new(B::shape()))
    }
}

impl<T: Described> Described for Option<T> {
    fn shape() -> Shape {
        Shape::Optional(Box::new(T::shape()))
    }
}

impl<K, T> Described for BTreeMap<K, T> {
    fn shape() -> Shape {
        Shape::Table
    }
}

impl<K, T, S> Described for HashMap<K, T, S> {
    fn shape() -> Shape {
        Shape::Table
    }
}
