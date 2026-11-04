use std::any::Any;

/// Declares unit structs that can be used as actions, named `namespace::Name`.
#[macro_export]
macro_rules! actions {
    ($namespace:ident, [ $( $(#[$attr:meta])* $name:ident),* $(,)? ]) => {
        $(
            #[derive(::std::clone::Clone, ::std::cmp::PartialEq, ::std::default::Default, ::std::fmt::Debug)]
            $(#[$attr])*
            pub struct $name;

            impl $crate::Action for $name {
                fn boxed_clone(&self) -> ::std::boxed::Box<dyn $crate::Action> {
                    ::std::boxed::Box::new(self.clone())
                }

                fn partial_eq(&self, action: &dyn $crate::Action) -> bool {
                    action.as_any().is::<Self>()
                }

                fn name(&self) -> &'static str {
                    concat!(stringify!($namespace), "::", stringify!($name))
                }
            }
        )*
    };
}

/// Actions are used to implement keyboard-driven UI. When you declare an action, you can bind keys
/// to the action in the keymap and listeners for that action in the element tree.
///
/// Declare actions with the [`actions!`] macro.
pub trait Action: Any + Send {
    /// Clone the action into a new box
    fn boxed_clone(&self) -> Box<dyn Action>;

    /// Do a partial equality check on this action and the other
    fn partial_eq(&self, action: &dyn Action) -> bool;

    /// Get the name of this action, for displaying in UI
    fn name(&self) -> &'static str;
}

impl std::fmt::Debug for dyn Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("dyn Action")
            .field("name", &self.name())
            .finish()
    }
}

impl dyn Action {
    /// Type-erase Action type.
    pub fn as_any(&self) -> &dyn Any {
        self as &dyn Any
    }
}
