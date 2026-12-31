//! One AXUIElement, released when dropped, and the values it hands back.

use anyhow::{bail, Result};
use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFNumber, CFRange, CFRetained, CFString, CFType, CGPoint, CGSize,
};
use std::ffi::c_void;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ptr::{self, NonNull};

#[derive(Clone)]
pub struct Ax(CFRetained<AXUIElement>);

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    /// The window server's number for an accessibility window. Not in the
    /// headers; it has kept this signature since OS X 10.
    fn _AXUIElementGetWindow(element: &AXUIElement, window: *mut u32) -> AXError;
}

/// Takes over a +1 reference an accessibility copy function wrote.
///
/// # Safety
/// `raw` is null or points to a `T` the caller owns one reference to.
unsafe fn owned<T: ?Sized + objc2_core_foundation::Type>(raw: *const T) -> Option<CFRetained<T>> {
    NonNull::new(raw.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) })
}

pub fn describe(error: AXError) -> &'static str {
    match error {
        AXError::CannotComplete => "the application did not answer in time",
        AXError::InvalidUIElement => "the element is gone",
        AXError::APIDisabled => "Accessibility permission is missing: System Settings > Privacy & Security > Accessibility",
        AXError::ActionUnsupported => "the element does not take that action",
        AXError::AttributeUnsupported | AXError::NoValue => "the element has no such attribute",
        _ => "the accessibility call failed",
    }
}

impl Ax {
    pub fn app(pid: u32) -> Self {
        // SAFETY: any pid is accepted; calls on a dead one return an error.
        Self(unsafe { AXUIElement::new_application(pid as libc::pid_t) })
    }

    pub fn system() -> Self {
        // SAFETY: no arguments.
        Self(unsafe { AXUIElement::new_system_wide() })
    }

    /// Bounds every message to this element; on the system-wide element, to all.
    pub fn timeout(&self, seconds: f32) {
        // SAFETY: a valid element and a positive timeout.
        unsafe { self.0.set_messaging_timeout(seconds) };
    }

    /// The window server's number, for a window.
    pub fn window_number(&self) -> Option<u32> {
        let mut number = 0;
        // SAFETY: a live element and a writable number.
        let error = unsafe { _AXUIElementGetWindow(&self.0, &mut number) };
        (error == AXError::Success && number != 0).then_some(number)
    }

    pub fn raw(&self) -> &AXUIElement {
        &self.0
    }

    /// The control under a point of the screen, as a click would find it.
    pub fn at(&self, x: i32, y: i32) -> Option<Ax> {
        let mut out: *const AXUIElement = ptr::null();
        // SAFETY: `out` is a valid slot for a +1 element.
        let error = unsafe {
            self.0
                .copy_element_at_position(x as f32, y as f32, NonNull::from(&mut out))
        };
        // SAFETY: written by the copy function above.
        let element = unsafe { owned(out) };
        element.filter(|_| error == AXError::Success).map(Ax)
    }

    pub fn set_point(&self, x: i32, y: i32) -> AXError {
        let mut point = CGPoint {
            x: x.into(),
            y: y.into(),
        };
        self.set_value(
            "AXPosition",
            AXValueType::CGPoint,
            NonNull::from(&mut point).cast(),
        )
    }

    pub fn set_size(&self, width: i32, height: i32) -> AXError {
        let mut size = CGSize {
            width: width.into(),
            height: height.into(),
        };
        self.set_value(
            "AXSize",
            AXValueType::CGSize,
            NonNull::from(&mut size).cast(),
        )
    }

    fn set_value(&self, name: &'static str, kind: AXValueType, data: NonNull<c_void>) -> AXError {
        // SAFETY: callers pass the type tag that matches the pointed-to value.
        match unsafe { AXValue::new(kind, data) } {
            Some(value) => self.set(name, &value),
            None => AXError::Failure,
        }
    }

    pub fn attr(&self, name: &'static str) -> Result<CFRetained<CFType>, AXError> {
        let key = CFString::from_static_str(name);
        let mut out: *const CFType = ptr::null();
        // SAFETY: `out` is a valid slot; on success it holds a +1 reference.
        let error = unsafe { self.0.copy_attribute_value(&key, NonNull::from(&mut out)) };
        // SAFETY: written by the copy function above.
        match (error, unsafe { owned(out) }) {
            (AXError::Success, Some(value)) => Ok(value),
            (AXError::Success, None) => Err(AXError::NoValue),
            (error, _) => Err(error),
        }
    }

    pub fn string(&self, name: &'static str) -> Option<String> {
        self.attr(name).ok().and_then(|v| text(&v))
    }

    pub fn boolean(&self, name: &'static str) -> Option<bool> {
        self.attr(name)
            .ok()
            .and_then(|v| v.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool))
    }

    pub fn element(&self, name: &'static str) -> Option<Ax> {
        self.attr(name).ok()?.downcast::<AXUIElement>().ok().map(Ax)
    }

    pub fn elements(&self, name: &'static str) -> Result<Vec<Ax>, AXError> {
        Ok(elements(&self.attr(name)?))
    }

    /// Several attributes in one message; a missing one is `None`.
    pub fn many(&self, names: &CFArray) -> Result<Vec<Option<CFRetained<CFType>>>> {
        let mut out: *const CFArray = ptr::null();
        // SAFETY: `names` holds CFStrings and `out` is a valid slot for a +1 array.
        let error = unsafe {
            self.0.copy_multiple_attribute_values(
                names,
                AXCopyMultipleAttributeOptions(0),
                NonNull::from(&mut out),
            )
        };
        // SAFETY: written by the copy function above.
        let values = unsafe { owned(out) };
        let Some(values) = values.filter(|_| error == AXError::Success) else {
            bail!("{}", describe(error));
        };
        // SAFETY: the array holds CF objects only.
        let values: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(values) };
        Ok(values.iter().map(|v| (!failed(&v)).then_some(v)).collect())
    }

    pub fn set(&self, name: &'static str, value: &CFType) -> AXError {
        let key = CFString::from_static_str(name);
        // SAFETY: a valid element, attribute name and value.
        unsafe { self.0.set_attribute_value(&key, value) }
    }

    pub fn set_boolean(&self, name: &'static str, on: bool) -> AXError {
        self.set(name, CFBoolean::new(on))
    }

    pub fn perform(&self, action: &'static str) -> AXError {
        let action = CFString::from_static_str(action);
        // SAFETY: a valid element and action name.
        unsafe { self.0.perform_action(&action) }
    }

    pub fn actions(&self) -> Vec<String> {
        let mut out: *const CFArray = ptr::null();
        // SAFETY: `out` is a valid slot for a +1 array.
        let error = unsafe { self.0.copy_action_names(NonNull::from(&mut out)) };
        // SAFETY: written by the copy function above.
        match unsafe { owned(out) } {
            Some(array) if error == AXError::Success => {
                // SAFETY: action names are CF objects.
                let array: CFRetained<CFArray<CFType>> =
                    unsafe { CFRetained::cast_unchecked(array) };
                array.iter().filter_map(|v| text(&v)).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The last `count` UTF-16 units of a text control, fetched as a range so a
    /// long scrollback is not copied whole.
    pub fn end_of_text(&self, count: usize) -> Option<String> {
        let total = self.attr("AXNumberOfCharacters").ok()?;
        let total = total.downcast_ref::<CFNumber>()?.as_i64()?;
        let length = i64::try_from(count).unwrap_or(i64::MAX).min(total);
        let mut range = CFRange::new((total - length) as isize, length as isize);
        // SAFETY: the type tag matches the pointed-to CFRange.
        let range = unsafe {
            AXValue::new(
                AXValueType::CFRange,
                NonNull::from(&mut range).cast::<c_void>(),
            )
        }?;
        let key = CFString::from_static_str("AXStringForRange");
        let mut out: *const CFType = ptr::null();
        // SAFETY: `out` is a valid slot for a +1 value.
        let error = unsafe {
            self.0
                .copy_parameterized_attribute_value(&key, &range, NonNull::from(&mut out))
        };
        // SAFETY: written by the copy function above.
        let value = unsafe { owned(out) }?;
        (error == AXError::Success).then(|| text(&value)).flatten()
    }

    pub fn pid(&self) -> Option<u32> {
        let mut pid: libc::pid_t = 0;
        // SAFETY: `pid` is a valid slot.
        let error = unsafe { self.0.pid(NonNull::from(&mut pid)) };
        (error == AXError::Success).then_some(pid as u32)
    }

    /// CFHash of the element: equal for two references to one control.
    pub fn identity(&self) -> u64 {
        let object: &CFType = &self.0;
        let mut hasher = DefaultHasher::new();
        object.hash(&mut hasher);
        hasher.finish()
    }

    pub fn alive(&self) -> bool {
        !matches!(self.attr("AXRole"), Err(AXError::InvalidUIElement))
    }
}

fn failed(value: &CFType) -> bool {
    value
        .downcast_ref::<AXValue>()
        // SAFETY: reads the type tag of a live AXValue.
        .is_some_and(|v| unsafe { v.r#type() } == AXValueType::AXError)
}

/// The strings of an array.
pub fn strings(array: &CFArray) -> Vec<String> {
    // SAFETY: a CFArray holds CF objects only.
    let array = unsafe { &*(array as *const CFArray).cast::<CFArray<CFType>>() };
    array.iter().filter_map(|v| text(&v)).collect()
}

pub fn elements(value: &CFRetained<CFType>) -> Vec<Ax> {
    let Ok(array) = value.clone().downcast::<CFArray>() else {
        return Vec::new();
    };
    // SAFETY: a CFArray holds CF objects only.
    let array: CFRetained<CFArray<CFType>> = unsafe { CFRetained::cast_unchecked(array) };
    array
        .iter()
        .filter_map(|v| v.downcast::<AXUIElement>().ok().map(Ax))
        .collect()
}

/// A string, number or boolean value as text.
pub fn text(value: &CFType) -> Option<String> {
    if let Some(s) = value.downcast_ref::<CFString>() {
        return Some(s.to_string());
    }
    if let Some(n) = value.downcast_ref::<CFNumber>() {
        return n
            .as_i64()
            .map(|n| n.to_string())
            .or_else(|| n.as_f64().map(|n| n.to_string()));
    }
    value
        .downcast_ref::<CFBoolean>()
        .map(|b| b.as_bool().to_string())
}

pub fn point(value: &CFType) -> Option<CGPoint> {
    let value = value.downcast_ref::<AXValue>()?;
    let mut point = CGPoint { x: 0.0, y: 0.0 };
    // SAFETY: the type tag matches the destination, which outlives the call.
    unsafe {
        value.value(
            AXValueType::CGPoint,
            NonNull::from(&mut point).cast::<c_void>(),
        )
    }
    .then_some(point)
}

pub fn size(value: &CFType) -> Option<CGSize> {
    let value = value.downcast_ref::<AXValue>()?;
    let mut size = CGSize {
        width: 0.0,
        height: 0.0,
    };
    // SAFETY: the type tag matches the destination, which outlives the call.
    unsafe {
        value.value(
            AXValueType::CGSize,
            NonNull::from(&mut size).cast::<c_void>(),
        )
    }
    .then_some(size)
}
