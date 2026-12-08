//! Reading and writing shapes.

pub mod brep;
pub mod document;
pub mod iges;
pub mod json;
#[cfg(feature = "parasolid")]
pub mod parasolid;
pub(crate) mod faces;
pub mod step;
pub mod stl;
