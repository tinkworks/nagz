//! The library of `tool`: [`broken_tool_lib`], [`private_fn`].

#[path = "../../dep/shared/elsewhere.rs"]
pub mod elsewhere;

/// [`private_fn`], [`elsewhere::Elsewhere`]
pub fn public_fn() {
    private_fn();
}

fn private_fn() {}
