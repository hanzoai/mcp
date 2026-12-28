//! UI Automation events for the windows that have been read. Applications that
//! draw their own controls raise these and no WinEvent.

use super::common::{Changes, Subscriptions};
use ::windows::Win32::System::Variant::VARIANT;
use ::windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationElement, IUIAutomationEventHandler, IUIAutomationEventHandler_Impl,
    IUIAutomationPropertyChangedEventHandler, IUIAutomationPropertyChangedEventHandler_Impl,
    IUIAutomationStructureChangedEventHandler, IUIAutomationStructureChangedEventHandler_Impl,
    StructureChangeType, TreeScope_Subtree, UIA_NamePropertyId, UIA_Text_TextChangedEventId,
    UIA_ToggleToggleStatePropertyId, UIA_ValueValuePropertyId, UIA_EVENT_ID, UIA_PROPERTY_ID,
};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use windows_core::{implement, Ref};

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

/// UI Automation objects are free threaded in the multithreaded apartment.
struct Passed<T>(T);
// SAFETY: the interfaces passed are used from the multithreaded apartment only.
unsafe impl<T> Send for Passed<T> {}

enum Order {
    Listen(u64, u32, Passed<IUIAutomationElement>),
    Stop(u64),
}

type Asked = Arc<Mutex<Subscriptions<u64>>>;

fn lock(asked: &Asked) -> MutexGuard<'_, Subscriptions<u64>> {
    // A panic elsewhere leaves sets that are still whole.
    asked.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Adding and removing handlers, which waits on the window's application, so it
/// has its own thread.
struct Listener {
    automation: IUIAutomation,
    changes: Arc<Changes>,
    asked: Asked,
    windows: HashMap<u64, Listening>,
}

impl Listener {
    fn run(mut self, orders: mpsc::Receiver<Order>) {
        for order in orders {
            match order {
                Order::Listen(window, pid, root) => {
                    let took = self.listen(window, pid, root.0);
                    lock(&self.asked).answered(window, took);
                }
                Order::Stop(window) => self.stop(window),
            }
        }
        for window in self.windows.keys().copied().collect::<Vec<_>>() {
            self.stop(window);
        }
    }

    fn stop(&mut self, window: u64) {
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

    fn listen(&mut self, window: u64, pid: u32, root: IUIAutomationElement) -> bool {
        let handler = |changes: &Arc<Changes>| Handler {
            pid,
            changes: changes.clone(),
        };
        let listening = Listening {
            text: handler(&self.changes).into(),
            property: handler(&self.changes).into(),
            structure: handler(&self.changes).into(),
            root,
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
                    &listening.root,
                    TreeScope_Subtree,
                    None,
                    &listening.text,
                )
                .and_then(|()| {
                    self.automation.AddPropertyChangedEventHandlerNativeArray(
                        &listening.root,
                        TreeScope_Subtree,
                        None,
                        &listening.property,
                        &properties,
                    )
                })
                .and_then(|()| {
                    self.automation.AddStructureChangedEventHandler(
                        &listening.root,
                        TreeScope_Subtree,
                        None,
                        &listening.structure,
                    )
                })
        };
        self.windows.insert(window, listening);
        if added.is_err() {
            self.stop(window);
            return false;
        }
        // What changed before it was listening was not reported.
        self.changes.changed(pid);
        true
    }
}

pub struct Events {
    asked: Asked,
    /// Closing it ends the listener.
    orders: Option<mpsc::Sender<Order>>,
    thread: Option<JoinHandle<()>>,
}

impl Events {
    pub fn new(automation: IUIAutomation, changes: Arc<Changes>) -> Result<Self> {
        let asked: Asked = Arc::default();
        let (orders, received) = mpsc::channel();
        let (automation, shared) = (Passed(automation), asked.clone());
        let thread = std::thread::Builder::new()
            .name("listen".into())
            .spawn(move || {
                let automation = automation;
                Listener {
                    automation: automation.0,
                    changes,
                    asked: shared,
                    windows: HashMap::new(),
                }
                .run(received);
            })?;
        Ok(Self {
            asked,
            orders: Some(orders),
            thread: Some(thread),
        })
    }

    fn order(&self, order: Order) {
        // The listener only ends when this sender is dropped.
        if let Some(orders) = &self.orders {
            let _ = orders.send(order);
        }
    }

    pub fn listens(&self, window: u64) -> bool {
        lock(&self.asked).heard(window)
    }

    /// Listen to a window from now on. Returns at once; one that refuses is
    /// asked again when it next comes to the front.
    pub fn listen(&self, window: u64, pid: u32, root: &IUIAutomationElement) {
        if lock(&self.asked).want(window) {
            self.order(Order::Listen(window, pid, Passed(root.clone())));
        }
    }

    pub fn front(&self, window: u64) {
        lock(&self.asked).front(window);
    }

    /// Stop listening to every window that is not in the list.
    pub fn keep(&self, open: &[u64]) {
        let gone = lock(&self.asked).keep(|window| open.contains(&window));
        for window in gone {
            self.order(Order::Stop(window));
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            // A panic in it has nothing left to clean up.
            let _ = thread.join();
        }
    }
}
