//! UI Automation events for the windows that have been read. Applications that
//! draw their own controls raise these and no WinEvent.

use super::common::Changes;
use ::windows::Win32::System::Variant::VARIANT;
use ::windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationElement, IUIAutomationEventHandler, IUIAutomationEventHandler_Impl,
    IUIAutomationPropertyChangedEventHandler, IUIAutomationPropertyChangedEventHandler_Impl,
    IUIAutomationStructureChangedEventHandler, IUIAutomationStructureChangedEventHandler_Impl,
    StructureChangeType, TreeScope_Subtree, UIA_NamePropertyId, UIA_Text_TextChangedEventId,
    UIA_ToggleToggleStatePropertyId, UIA_ValueValuePropertyId, UIA_EVENT_ID, UIA_PROPERTY_ID,
};
use std::collections::HashMap;
use std::sync::Arc;
use windows_core::{implement, Ref};

/// Most windows listened to at once; the oldest is dropped for a new one.
const WINDOWS: usize = 32;

#[implement(
    IUIAutomationEventHandler,
    IUIAutomationPropertyChangedEventHandler,
    IUIAutomationStructureChangedEventHandler
)]
struct Handler {
    pid: u32,
    changes: Arc<Changes>,
}

impl IUIAutomationEventHandler_Impl for Handler_Impl {
    fn HandleAutomationEvent(
        &self,
        _sender: Ref<'_, IUIAutomationElement>,
        _event: UIA_EVENT_ID,
    ) -> windows_core::Result<()> {
        self.changes.changed(self.pid);
        Ok(())
    }
}

impl IUIAutomationPropertyChangedEventHandler_Impl for Handler_Impl {
    fn HandlePropertyChangedEvent(
        &self,
        _sender: Ref<'_, IUIAutomationElement>,
        _property: UIA_PROPERTY_ID,
        _value: &VARIANT,
    ) -> windows_core::Result<()> {
        self.changes.changed(self.pid);
        Ok(())
    }
}

impl IUIAutomationStructureChangedEventHandler_Impl for Handler_Impl {
    fn HandleStructureChangedEvent(
        &self,
        _sender: Ref<'_, IUIAutomationElement>,
        _change: StructureChangeType,
        _runtime: *const ::windows::Win32::System::Com::SAFEARRAY,
    ) -> windows_core::Result<()> {
        self.changes.changed(self.pid);
        Ok(())
    }
}

struct Listening {
    root: IUIAutomationElement,
    text: IUIAutomationEventHandler,
    property: IUIAutomationPropertyChangedEventHandler,
    structure: IUIAutomationStructureChangedEventHandler,
}

pub struct Events {
    automation: IUIAutomation,
    changes: Arc<Changes>,
    windows: HashMap<u64, Listening>,
    /// Oldest first.
    order: Vec<u64>,
}

impl Events {
    pub fn new(automation: IUIAutomation, changes: Arc<Changes>) -> Self {
        Self {
            automation,
            changes,
            windows: HashMap::new(),
            order: Vec::new(),
        }
    }

    pub fn listens(&self, window: u64) -> bool {
        self.windows.contains_key(&window)
    }

    fn stop(&mut self, window: u64) {
        self.order.retain(|&w| w != window);
        let Some(l) = self.windows.remove(&window) else {
            return;
        };
        // Nothing to do if removal fails: the window is gone or its application
        // no longer answers, and the handler only counts.
        // SAFETY: removes the handlers added for this element.
        unsafe {
            let _ = self.automation.RemoveAutomationEventHandler(
                UIA_Text_TextChangedEventId,
                &l.root,
                &l.text,
            );
            let _ = self
                .automation
                .RemovePropertyChangedEventHandler(&l.root, &l.property);
            let _ = self
                .automation
                .RemoveStructureChangedEventHandler(&l.root, &l.structure);
        }
    }

    /// Listen to a window. One that refuses is read again each time instead.
    pub fn listen(&mut self, window: u64, pid: u32, root: &IUIAutomationElement) {
        if self.listens(window) {
            return;
        }
        if self.order.len() >= WINDOWS {
            self.stop(self.order[0]);
        }
        let handler = |changes: &Arc<Changes>| Handler {
            pid,
            changes: changes.clone(),
        };
        let listening = Listening {
            root: root.clone(),
            text: handler(&self.changes).into(),
            property: handler(&self.changes).into(),
            structure: handler(&self.changes).into(),
        };
        let properties = [
            UIA_NamePropertyId,
            UIA_ValueValuePropertyId,
            UIA_ToggleToggleStatePropertyId,
        ];
        // SAFETY: live element and handlers, which are kept until removed.
        let added = unsafe {
            self.automation
                .AddAutomationEventHandler(
                    UIA_Text_TextChangedEventId,
                    root,
                    TreeScope_Subtree,
                    None,
                    &listening.text,
                )
                .and_then(|()| {
                    self.automation.AddPropertyChangedEventHandlerNativeArray(
                        root,
                        TreeScope_Subtree,
                        None,
                        &listening.property,
                        &properties,
                    )
                })
                .and_then(|()| {
                    self.automation.AddStructureChangedEventHandler(
                        root,
                        TreeScope_Subtree,
                        None,
                        &listening.structure,
                    )
                })
        };
        self.windows.insert(window, listening);
        self.order.push(window);
        if added.is_err() {
            self.stop(window);
        }
    }

    /// Stop listening to every window that is not in the list.
    pub fn keep(&mut self, open: &[u64]) {
        for window in self.order.clone() {
            if !open.contains(&window) {
                self.stop(window);
            }
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.keep(&[]);
    }
}
