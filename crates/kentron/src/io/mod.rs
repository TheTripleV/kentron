//! Reading and writing shapes.

pub mod brep;
pub mod iges;
#[cfg(feature = "parasolid")]
pub mod parasolid;
pub(crate) mod faces;
pub mod step;
pub mod stl;
