pub mod bir;
pub mod c_util;
pub mod emit_c;
pub mod emit_types;
pub mod schema;

pub use bir::{lower_program, BirProgram, CodegenError, CodegenOptions, EmitMode};
pub use emit_c::emit_c;
