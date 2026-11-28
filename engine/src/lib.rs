//! BangBang battle engine.
//!
//! Each part replaces Python code of `server/` and must give the same results, bit for
//! bit. The parts have no clock, no sockets and no database access: the caller passes
//! every input. `engine/checks/` compares each part with the Python code it replaces.
//!
//! The `python` feature adds the bindings that the checks and the server use.

#[cfg(feature = "arena")]
pub mod arena;
#[cfg(feature = "combat_math")]
pub mod combat_math;
#[cfg(feature = "decimal")]
pub mod decimal;
#[cfg(feature = "events")]
pub mod events;
#[cfg(feature = "geometry")]
pub mod geometry;
#[cfg(feature = "navigation")]
pub mod navigation;
#[cfg(feature = "protocol")]
pub mod protocol;
#[cfg(feature = "rng")]
pub mod rng;
#[cfg(feature = "tables")]
pub mod tables;

#[cfg(feature = "python")]
mod python {
    use pyo3::prelude::*;

    #[pymodule]
    fn bb_engine(m: &Bound<'_, PyModule>) -> PyResult<()> {
        let mut parts: Vec<&str> = Vec::new();
        #[cfg(feature = "arena")]
        {
            crate::arena::py::register(m)?;
            parts.push("arena");
        }
        #[cfg(feature = "combat_math")]
        {
            crate::combat_math::py::register(m)?;
            parts.push("combat_math");
        }
        #[cfg(feature = "decimal")]
        {
            crate::decimal::py::register(m)?;
            parts.push("decimal");
        }
        #[cfg(feature = "events")]
        {
            crate::events::py::register(m)?;
            parts.push("events");
        }
        #[cfg(feature = "geometry")]
        {
            crate::geometry::py::register(m)?;
            parts.push("geometry");
        }
        #[cfg(feature = "navigation")]
        {
            crate::navigation::py::register(m)?;
            parts.push("navigation");
        }
        #[cfg(feature = "protocol")]
        {
            crate::protocol::py::register(m)?;
            parts.push("protocol");
        }
        #[cfg(feature = "rng")]
        {
            crate::rng::py::register(m)?;
            parts.push("rng");
        }
        #[cfg(feature = "tables")]
        {
            crate::tables::py::register(m)?;
            parts.push("tables");
        }
        m.add("PARTS", parts)?;
        Ok(())
    }
}
