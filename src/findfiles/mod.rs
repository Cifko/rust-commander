//! Find Files (F50, Alt+F7). T254 fills in the rest of this module (`FindForm`,
//! `FindQuery`, `FindWindow`, ...); for now it only wires up `mask` (T252,
//! F50.6/F50.7) and `content` (T253, F50.9-F50.11).
//!
//! See docs/DESIGN.md section 5.27.

pub mod content;
pub mod mask;
