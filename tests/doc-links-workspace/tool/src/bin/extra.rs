//! Documented with its private items: [`broken_extra`], [`main`].

/// Private, and read: [`broken_private_in_bin`], [`tool::public_fn`].
fn helper() {}

/// Public in a binary: [`helper`].
pub fn public() {
    helper();
}

fn main() {
    public();
}
