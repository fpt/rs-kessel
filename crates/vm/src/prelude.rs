//! What `std`'s prelude would give the machine's modules, from `alloc`, so
//! they read the same with and without `std`.

#[allow(unused_imports)]
pub use alloc::{
    boxed::Box,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
