use core::ffi::c_void;
use core::ptr;
use std::boxed::Box;
use std::ffi::CString;
use std::sync::OnceLock;

use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, ClassBuilder, Sel};
use objc2::{msg_send, sel, ClassType};
use objc2_foundation::{
    ns_string, NSDictionary, NSKeyValueChangeKey, NSKeyValueChangeNewKey,
    NSKeyValueObservingOptions, NSNumber, NSObjectNSKeyValueObserverRegistration, NSString,
    NSValue,
};
use objc2_quartz_core::{CALayer, CAMetalLayer};

/// The instance variable that points at the root layer: a boxed `Weak<CALayer>`.
const ROOT: &core::ffi::CStr = c"_rawWindowMetalRoot";

/// The class of a `CAMetalLayer` that will automatically update its bounds and scale factor to
/// match its super layer.
///
/// See the documentation on Key-Value Observing for details on how this works in general:
/// <https://developer.apple.com/library/archive/documentation/Cocoa/Conceptual/KeyValueObserving/KeyValueObserving.html>
///
/// Objective-C knows all the classes of a process by their names alone, and a host loads many
/// plug-ins into one process. With a fixed name, the first plug-in to open its window takes the
/// name, and every other one that carries this crate fails to make its layer and stays blank. So
/// the class is made at run time, under a name that holds the address of a static of this very
/// binary, and moves on to the next number should even that be taken.
fn class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let here = ptr::from_ref(&CLASS) as usize;
        let mut builder = (0..1000)
            .find_map(|n| {
                let name = CString::new(std::format!("RawWindowMetalLayer_{here:x}_{n}")).ok()?;
                ClassBuilder::new(&name, CAMetalLayer::class())
            })
            .expect("a free name for the layer's class");
        builder.add_ivar::<*mut c_void>(ROOT);
        // SAFETY: The signatures are those of `NSObject`.
        unsafe {
            builder.add_method(
                sel!(observeValueForKeyPath:ofObject:change:context:),
                observe_value as unsafe extern "C-unwind" fn(_, _, _, _, _, _),
            );
            builder.add_method(
                sel!(dealloc),
                dealloc as unsafe extern "C-unwind" fn(_, _),
            );
        }
        builder.register()
    })
}

/// Where the pointer to the root layer lives in `layer`.
fn root(layer: &AnyObject) -> *mut *mut c_void {
    let ivar = class()
        .instance_variable(ROOT)
        .expect("the layer's instance variable");
    // SAFETY: `layer` is an instance of `class()`, which has this instance variable.
    unsafe { ivar.load_ptr::<*mut c_void>(layer) }
}

/// The context pointer, to differentiate between key-value observing registered by this class, and
/// the superclass.
fn context() -> *mut c_void {
    ptr::from_ref(class()).cast_mut().cast()
}

/// Create a new custom layer that tracks parameters from the given super layer.
pub(crate) fn following(root_layer: &CALayer) -> Retained<CAMetalLayer> {
    // SAFETY: Initializing `CAMetalLayer` is safe, and so is its subclass: a zeroed instance
    // variable is a layer without a root.
    let this: Retained<CAMetalLayer> = unsafe { msg_send![class(), new] };
    let weak = Box::into_raw(Box::new(Weak::new(root_layer)));
    // SAFETY: The instance variable is there, and nobody else has seen the layer yet.
    unsafe { *root(&this) = weak.cast() };

    // Add the layer as a sublayer of the root layer.
    root_layer.addSublayer(&this);

    // Do not use auto-resizing mask.
    //
    // This is done to work around a bug in macOS 14 and above, where views using auto layout may
    // end up setting fractional values as the bounds, and that in turn doesn't propagate properly
    // through the auto-resizing mask and with contents gravity.
    //
    // Instead, we keep the bounds of the layer in sync with the root layer using an observer, see
    // below.
    //
    // this.setAutoresizingMask(kCALayerHeightSizable | kCALayerWidthSizable);

    // AppKit / UIKit automatically sets the correct scale factor and bounds for layers attached to
    // a view. Our layer, however, is not directly attached to a view, and so we need to observe
    // changes to the root layer's parameters, and apply them to our layer.
    //
    // Note the use of `NSKeyValueObservingOptionInitial` to also set the initial values here.
    //
    // SAFETY: The observer is deregistered in `dealloc`.
    unsafe {
        for key in [ns_string!("contentsScale"), ns_string!("bounds")] {
            root_layer.addObserver_forKeyPath_options_context(
                &this,
                key,
                NSKeyValueObservingOptions::New | NSKeyValueObservingOptions::Initial,
                context(),
            );
        }
    }

    // The default content gravity (`kCAGravityResize`) is a fine choice for most applications, as
    // it masks / alleviates issues with resizing and behaves better when moving the window between
    // monitors, so we won't modify that.
    this
}

unsafe extern "C-unwind" fn dealloc(this: *mut AnyObject, _: Sel) {
    // SAFETY: Objective-C calls this once, with the layer that goes.
    let layer = unsafe { &*this.cast::<CAMetalLayer>() };
    // SAFETY: The instance variable is there.
    let weak = unsafe { *root(layer) };
    if !weak.is_null() {
        // SAFETY: It was boxed in `following`, and is freed only here.
        let weak = unsafe { Box::from_raw(weak.cast::<Weak<CALayer>>()) };
        // It is possible for the root layer to be de-allocated before the custom layer. In that
        // case, the observer is already de-registered, and so we don't need to do anything.
        if let Some(root_layer) = weak.load() {
            // SAFETY: The observer is registered for these key paths in `following`.
            unsafe {
                root_layer.removeObserver_forKeyPath(layer, ns_string!("contentsScale"));
                root_layer.removeObserver_forKeyPath(layer, ns_string!("bounds"));
            }
        }
    }
    // SAFETY: The last thing a `dealloc` does.
    unsafe { msg_send![super(this, CAMetalLayer::class()), dealloc] }
}

unsafe extern "C-unwind" fn observe_value(
    this: &CAMetalLayer,
    _: Sel,
    key_path: Option<&NSString>,
    object: Option<&AnyObject>,
    change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
    their_context: *mut c_void,
) {
    // An unrecognized context must belong to the super class.
    if their_context != context() {
        // SAFETY: The signature is correct, and it's safe to forward to the superclass' method when
        // we're overriding the method.
        return unsafe {
            msg_send![
                super(this, CAMetalLayer::class()),
                observeValueForKeyPath: key_path,
                ofObject: object,
                change: change,
                context: their_context,
            ]
        };
    }

    // SAFETY: The static is declared with the correct type in `objc2`.
    let key = unsafe { NSKeyValueChangeNewKey };
    let Some(new) = change.and_then(|c| c.objectForKey(key)) else {
        return;
    };

    // NOTE: Setting these values usually causes a quarter second animation to occur, which is
    // undesirable.
    //
    // However, since we're setting them inside an observer, there already is a transaction ongoing,
    // and as such we don't need to wrap this in a `CATransaction` ourselves.

    if key_path == Some(ns_string!("contentsScale")) {
        // Set the scale factor of the layer to match the root layer when it changes (e.g. if moved
        // to a different monitor, or monitor settings changed).
        if let Ok(scale) = new.downcast::<NSNumber>() {
            this.setContentsScale(scale.as_cgfloat());
        }
    } else if key_path == Some(ns_string!("bounds")) {
        // Set `bounds` and `position` so that the new layer is inside the superlayer.
        //
        // This differs from just setting the `bounds`, as it also takes into account any
        // translation that the superlayer may have that we'd want to preserve.
        if let Some(bounds) = new
            .downcast::<NSValue>()
            .ok()
            .and_then(|value| value.get_rect())
        {
            this.setFrame(bounds);
        }
    }
}

#[cfg(test)]
mod tests {
    use objc2::runtime::NSObject;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};

    use super::*;

    #[test]
    fn another_plugin_may_hold_the_old_name() {
        let taken = ClassBuilder::new(c"RawWindowMetalLayer", NSObject::class());
        let _theirs = taken.map(ClassBuilder::register);
        let root_layer = CALayer::new();
        let layer = following(&root_layer);
        // SAFETY: Nobody changes the list meanwhile.
        assert!(unsafe { root_layer.sublayers() }.is_some());
        drop(layer);
    }

    #[test]
    fn release_order_does_not_matter() {
        let root_layer = CALayer::new();
        let layer = following(&root_layer);
        drop(root_layer);
        drop(layer);

        let root_layer = CALayer::new();
        let layer = following(&root_layer);
        drop(layer);
        drop(root_layer);
    }

    #[test]
    fn scale_factor_propagates() {
        let root_layer = CALayer::new();
        let layer = following(&root_layer);

        root_layer.setContentsScale(3.0);
        assert_eq!(layer.contentsScale(), 3.0);
    }

    #[test]
    fn bounds_propagates() {
        let root_layer = CALayer::new();
        let layer = following(&root_layer);

        root_layer.setBounds(CGRect::new(
            CGPoint::new(10.0, 20.0),
            CGSize::new(30.0, 40.0),
        ));
        assert_eq!(layer.position(), CGPoint::new(25.0, 40.0));
        assert_eq!(
            layer.bounds(),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(30.0, 40.0),)
        );
    }

    #[test]
    fn superlayer_can_remove_all_sublayers() {
        let root_layer = CALayer::new();
        let layer = following(&root_layer);
        layer.removeFromSuperlayer();
        drop(layer);
        root_layer.setContentsScale(3.0);
    }
}
