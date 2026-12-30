//! Every decision about which stars are in the map, and where. `DISTANCES.md` explains them, with their sources.
//!
//! - [`star`]: which columns are used, and how a star gets its place and its brightness.
//! - [`distance`]: how far away it is, in each of the three versions of the map.
//! - [`members`]: the Magellanic Clouds and globular clusters, whose stars need more than their own measurements.
//! - [`hipparcos`]: bright stars that Gaia lacks, or whose measurement is unreliable.
//! - [`files`]: downloads and reads the published catalogues. It decides nothing.
//!
//! Everything else in this repository only stores and draws the result. The app and the builder of the star files use this
//! package, and there is no second copy of these rules.

pub mod distance;
#[cfg(feature = "files")]
pub mod files;
pub mod hipparcos;
pub mod members;
pub mod star;

pub use distance::{Kind, Mode};
pub use star::{place, PlacedStar, RawStar};
