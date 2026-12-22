//! MSAA (IAccessible) for the custom-drawn controls. One shared object per control window, plus one object per item
//! that a client asks for (get_accChild); the control answers two private messages, so no object holds a pointer into
//! the control's state. Item objects also answer IAccessible2 (QueryService), whose groupPosition is how NVDA reads
//! "3 of 15" from an MSAA program: it never reads UI Automation's PositionInSet for a window without a native provider.
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::Win32::Foundation::{
    CO_E_OBJNOTCONNECTED,
    DISP_E_MEMBERNOTFOUND,
    E_INVALIDARG,
    E_NOINTERFACE,
    E_NOTIMPL,
    E_POINTER,
    HWND,
    LPARAM,
    LRESULT,
    POINT,
    RECT,
    S_FALSE,
    S_OK,
    WPARAM,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::System::Com::{
    CoDisconnectObject,
    IDispatch,
    IDispatch_Impl,
    IServiceProvider,
    IServiceProvider_Impl,
    ITypeInfo,
};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::{
    ANNO_CONTAINER,
    AccessibleObjectFromWindow,
    CAccPropServices,
    IAccIdentity,
    IAccIdentity_Impl,
    IAccPropServer,
    IAccPropServer_Impl,
    IAccPropServices,
    IAccessible,
    IAccessible_Impl,
    LresultFromObject,
    NAVDIR_FIRSTCHILD,
    NAVDIR_LASTCHILD,
    NAVDIR_NEXT,
    NAVDIR_PREVIOUS,
    NotifyWinEvent,
    PositionInSet_Property_GUID,
    ROLE_SYSTEM_BUTTONDROPDOWN,
    ROLE_SYSTEM_BUTTONMENU,
    ROLE_SYSTEM_LISTITEM,
    ROLE_SYSTEM_MENUITEM,
    ROLE_SYSTEM_OUTLINEITEM,
    ROLE_SYSTEM_PAGETAB,
    ROLE_SYSTEM_PUSHBUTTON,
    SizeOfSet_Property_GUID,
};
use windows::Win32::UI::Controls::{
    STATE_SYSTEM_FOCUSABLE,
    STATE_SYSTEM_INVISIBLE,
    STATE_SYSTEM_OFFSCREEN,
    STATE_SYSTEM_UNAVAILABLE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect,
    GetWindowRect,
    IsChild,
    IsWindowVisible,
    OBJID_CLIENT,
    OBJID_WINDOW,
    PostMessageW,
    STATE_SYSTEM_FOCUSED,
    STATE_SYSTEM_SELECTED,
    SendMessageW,
    WM_APP,
};
use windows::core::{
    AgileReference,
    BOOL,
    BSTR,
    ComObject,
    GUID,
    HRESULT,
    IUnknown,
    IUnknownImpl,
    Interface,
    Result,
    implement,
};

use crate::com::Hwnd;

/// Sent by the object; lparam = *mut Tree to fill. The control returns LRESULT(1) when it filled it.
pub const WM_ACC_ITEMS: u32 = WM_APP + 0x3F00;
/// Posted by accDoDefaultAction; wparam = item index (0-based). The control does what a click on it does.
pub const WM_ACC_INVOKE: u32 = WM_APP + 0x3F01;

#[derive(Default)]
pub struct Tree {
    pub name: String,
    pub role: u32,
    pub focusable: bool,
    pub focus: Option<usize>,
    pub items: Vec<Item>,
}

#[derive(Default, Clone)]
pub struct Item {
    pub name: String,
    pub description: String,
    pub role: u32,
    pub state: u32,
    /// Client coordinates.
    pub rect: RECT,
    /// "" = no default action.
    pub action: &'static str,
    /// "" = none, e.g. "Alt+Left".
    pub shortcut: String,
}

/// One per control window, owned by the control's State. Clients and the item objects they hold keep the object
/// alive; dropping this cuts the window link for all of them.
pub struct Server(
    ComObject<Accessible>,
    Option<(IAccPropServices, IAccPropServer)>,
);

/// The UIA properties that say "3 of 12": MSAA has no field for them, so an oleacc annotation answers them.
const SET_PROPS: [GUID; 2] = [PositionInSet_Property_GUID, SizeOfSet_Property_GUID];

impl Server {
    pub fn new(hwnd: HWND) -> Server {
        Server(
            ComObject::new(Accessible {
                hwnd: AtomicIsize::new(hwnd.0 as isize),
                item: None,
                was: Default::default(),
            }),
            annotate(hwnd).ok(),
        )
    }

    pub fn answer(&self, wparam: WPARAM) -> LRESULT {
        unsafe {
            LresultFromObject(
                &IAccessible::IID,
                wparam,
                &self.0.to_interface::<IAccessible>(),
            )
        }
    }
}

impl Drop for Server {
    // Clients may keep the object after the window is gone: cut the window link and the remote proxies.
    fn drop(&mut self) {
        if let Some((svc, sets)) = &self.1 {
            let _ =
                unsafe { svc.ClearHwndProps(self.0.hwnd(), OBJID_CLIENT.0 as u32, 0, &SET_PROPS) };
            let _ = unsafe { CoDisconnectObject(sets, None) };
        }
        self.0.hwnd.store(0, Ordering::Relaxed);
        let _ = unsafe { CoDisconnectObject(&self.0.to_interface::<IUnknown>(), None) };
    }
}

thread_local! {
    /// The (window, message, lParam) this thread's `send_own` is sending right now; lParam 0 when none.
    static SENDING: Cell<(isize, u32, isize)> = const { Cell::new((0, 0, 0)) };
}

/// Sends a private message whose lParam is a pointer (WM_ACC_ITEMS, a control's WM_NOTIFY) to `hwnd`, a window of
/// this thread, marked so that its handler's `own_send` accepts it. Any program on the desktop can post or send
/// these message ids with a pointer of its choosing; only a send made here is marked.
pub fn send_own(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let before = SENDING.replace((hwnd.0 as isize, msg, lparam.0));
    let r = unsafe { SendMessageW(hwnd, msg, Some(wparam), Some(lparam)) };
    SENDING.set(before);
    r
}

/// Whether the message `hwnd` is handling, `msg` with this `lparam`, is a `send_own` of this thread to that window:
/// the send to a window of the same thread is a direct call, so the mark is still set. A posted message (rexplorer
/// posts none of these, and a modal loop dispatches posted ones too), one sent from another thread or process, or one
/// that reaches another window or carries another message id while our send is on the stack is not marked.
/// InSendMessageEx cannot decide it: inside a message another thread sent (WM_GETOBJECT from a screen reader, say) it
/// reports a send for our own nested same-thread sends as well.
pub fn own_send(hwnd: HWND, msg: u32, lparam: LPARAM) -> bool {
    lparam.0 != 0 && SENDING.get() == (hwnd.0 as isize, msg, lparam.0)
}

pub fn is_client(lparam: LPARAM) -> bool {
    lparam.0 as u32 as i32 == OBJID_CLIENT.0
}

pub fn child_id(item: Option<usize>) -> i32 {
    item.map_or(0, |i| i as i32 + 1)
}

/// Call after the state change is complete, never inside a borrow of the control's State.
pub fn event(event: u32, hwnd: HWND, item: Option<usize>) {
    unsafe { NotifyWinEvent(event, hwnd, OBJID_CLIENT.0, child_id(item)) };
}

/// Has a screen reader read `item`'s name without moving its focus there: NVDA speaks the name of an MSAA object on
/// a live region change, from any window of the foreground program. Call as `event`.
pub fn say(hwnd: HWND, item: Option<usize>) {
    event(
        windows::Win32::UI::WindowsAndMessaging::EVENT_OBJECT_LIVEREGIONCHANGED,
        hwnd,
        item,
    );
}

/// Has a screen reader read the focused `item` again (Enter went somewhere and the keyboard stayed). A UI Automation
/// client reads the repeated focus event; NVDA drops a focus event whose item object is already its focus
/// (`isDuplicateIAccessibleEvent`), so it hears the name through `say`. Call as `event`.
pub fn reread(hwnd: HWND, item: Option<usize>) {
    event(
        windows::Win32::UI::WindowsAndMessaging::EVENT_OBJECT_FOCUS,
        hwnd,
        item,
    );
    say(hwnd, item);
}

/// Names a standard control that has no label (an Edit) for screen readers: an oleacc annotation that lives as
/// long as the window. COM must be up on the calling thread.
pub fn set_name(hwnd: HWND, name: &str) -> Result<()> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Accessibility::{CAccPropServices, IAccPropServices, PROPID_ACC_NAME};
    unsafe {
        let svc: IAccPropServices =
            CoCreateInstance(&CAccPropServices, None, CLSCTX_INPROC_SERVER)?;
        svc.SetHwndPropStr(
            hwnd,
            OBJID_CLIENT.0 as u32,
            0,
            PROPID_ACC_NAME,
            &windows::core::HSTRING::from(name),
        )
    }
}

/// Puts `Sets` behind the window's items' PositionInSet and SizeOfSet. COM must be up on the window's thread.
fn annotate(hwnd: HWND) -> Result<(IAccPropServices, IAccPropServer)> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    unsafe {
        let svc: IAccPropServices =
            CoCreateInstance(&CAccPropServices, None, CLSCTX_INPROC_SERVER)?;
        let server: IAccPropServer = Sets {
            hwnd: hwnd.into(),
            svc: AgileReference::new(&svc)?,
        }
        .into();
        svc.SetHwndPropServer(
            hwnd,
            OBJID_CLIENT.0 as u32,
            0,
            &SET_PROPS,
            &server,
            ANNO_CONTAINER,
        )?;
        Ok((svc, server))
    }
}

/// The set an item counts in: list items, tabs, tree and menu items among their own kind, every button kind as one.
fn set_kind(role: u32) -> Option<u32> {
    match role {
        ROLE_SYSTEM_LISTITEM
        | ROLE_SYSTEM_PAGETAB
        | ROLE_SYSTEM_OUTLINEITEM
        | ROLE_SYSTEM_MENUITEM => Some(role),
        ROLE_SYSTEM_PUSHBUTTON | ROLE_SYSTEM_BUTTONMENU | ROLE_SYSTEM_BUTTONDROPDOWN => {
            Some(ROLE_SYSTEM_PUSHBUTTON)
        }
        _ => None,
    }
}

/// Item `i`'s (1-based position, size) in its set: the run of shown neighbours of the same kind, so Home's tiles, pills
/// and rows are three sets and the tab strip's New tab button is not a tab. None for a button alone in its run (one
/// list item still reads "1 of 1").
pub fn position(items: &[Item], i: usize) -> Option<(usize, usize)> {
    let kind = |j: usize| set_kind(items[j].role);
    let shown: Vec<usize> = (0..items.len())
        .filter(|&j| items[j].state & STATE_SYSTEM_INVISIBLE.0 == 0)
        .collect();
    let k = kind(i)?;
    let at = shown.iter().position(|&j| j == i)?;
    let start = shown[..at].iter().rposition(|&j| kind(j) != Some(k)).map_or(0, |p| p + 1);
    let end = shown[at..]
        .iter()
        .position(|&j| kind(j) != Some(k))
        .map_or(shown.len(), |p| at + p);
    (end - start > 1 || k != ROLE_SYSTEM_PUSHBUTTON).then_some((at - start + 1, end - start))
}

// Not agile, like Accessible: it reads the tree with a send that only the window's own thread may make.
// The fields are still Send + Sync as 0.101's #[implement] requires of every object: the handle as an
// integer (`Hwnd`), the service behind an agile reference resolved in the caller's apartment.
#[implement(IAccPropServer, Agile = false)]
struct Sets {
    hwnd: Hwnd,
    svc: AgileReference<IAccPropServices>,
}

impl IAccPropServer_Impl for Sets_Impl {
    fn GetPropValue(
        &self,
        pidstring: *const u8,
        dwidstringlen: u32,
        idprop: &GUID,
        pvarvalue: *mut VARIANT,
        pfhasprop: *mut BOOL,
    ) -> Result<()> {
        if pidstring.is_null() || pvarvalue.is_null() || pfhasprop.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { pfhasprop.write(false.into()) };
        let (mut hwnd, mut obj, mut kid) = (HWND::default(), 0, 0);
        unsafe {
            self.svc.resolve()?.DecomposeHwndIdentityString(
                std::slice::from_raw_parts(pidstring, dwidstringlen as usize),
                &mut hwnd,
                &mut obj,
                &mut kid,
            )?
        };
        let (Some(i), Some(t)) = (
            (kid as usize).checked_sub(1),
            (hwnd == self.hwnd.get()).then(|| tree_of(hwnd)).flatten(),
        ) else {
            return Ok(());
        };
        if let Some((pos, size)) = (i < t.items.len()).then(|| position(&t.items, i)).flatten() {
            unsafe {
                // The caller's VARIANT may be uninitialised: written over, never dropped.
                pvarvalue.write(VARIANT::from(if *idprop == PositionInSet_Property_GUID {
                    pos
                } else {
                    size
                } as i32));
                pfhasprop.write(true.into());
            }
        }
        Ok(())
    }
}

/// The control's items, asked of the window; None when it is gone or does not answer.
fn tree_of(hwnd: HWND) -> Option<Tree> {
    let mut tree = Tree::default();
    (!hwnd.is_invalid()
        && send_own(
            hwnd,
            WM_ACC_ITEMS,
            WPARAM(0),
            LPARAM(&mut tree as *mut Tree as isize),
        )
        .0 == 1)
        .then_some(tree)
}

pub fn object(hwnd: HWND) -> Result<IAccessible> {
    let mut p = std::ptr::null_mut();
    unsafe { AccessibleObjectFromWindow(hwnd, OBJID_CLIENT.0 as u32, &IAccessible::IID, &mut p)? };
    Ok(unsafe { IAccessible::from_raw(p) })
}

#[allow(non_snake_case)] // the IDL's names
mod ia2 {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Accessibility::{IAccessible, IAccessible_Impl};
    use windows::core::{BSTR, HRESULT, interface};

    /// IAccessible2 (github.com/LinuxA11y/IAccessible2, api/Accessible2.idl), in the IDL's order. Its proxy/stub is
    /// not ours to ship: a client that marshals it registers one in our process, as NVDA does (nvdaHelper ia2Support).
    #[interface("E89F726E-C4F4-4c19-BB19-B647D7FA8478")]
    pub unsafe trait IAccessible2: IAccessible {
        pub unsafe fn nRelations(&self, n: *mut i32) -> HRESULT;
        pub unsafe fn relation(&self, index: i32, relation: *mut *mut std::ffi::c_void) -> HRESULT;
        pub unsafe fn relations(
            &self,
            max: i32,
            relations: *mut *mut std::ffi::c_void,
            n: *mut i32,
        ) -> HRESULT;
        pub unsafe fn role(&self, role: *mut i32) -> HRESULT;
        pub unsafe fn scrollTo(&self, kind: i32) -> HRESULT;
        pub unsafe fn scrollToPoint(&self, kind: i32, x: i32, y: i32) -> HRESULT;
        pub unsafe fn groupPosition(
            &self,
            level: *mut i32,
            similar: *mut i32,
            position: *mut i32,
        ) -> HRESULT;
        pub unsafe fn states(&self, states: *mut i32) -> HRESULT;
        pub unsafe fn extendedRole(&self, role: *mut BSTR) -> HRESULT;
        pub unsafe fn localizedExtendedRole(&self, role: *mut BSTR) -> HRESULT;
        pub unsafe fn nExtendedStates(&self, n: *mut i32) -> HRESULT;
        pub unsafe fn extendedStates(
            &self,
            max: i32,
            states: *mut *mut BSTR,
            n: *mut i32,
        ) -> HRESULT;
        pub unsafe fn localizedExtendedStates(
            &self,
            max: i32,
            states: *mut *mut BSTR,
            n: *mut i32,
        ) -> HRESULT;
        pub unsafe fn uniqueID(&self, id: *mut i32) -> HRESULT;
        pub unsafe fn windowHandle(&self, hwnd: *mut HWND) -> HRESULT;
        pub unsafe fn indexInParent(&self, index: *mut i32) -> HRESULT;
        pub unsafe fn locale(&self, locale: *mut [BSTR; 3]) -> HRESULT;
        pub unsafe fn attributes(&self, attributes: *mut BSTR) -> HRESULT;
    }
}
use ia2::{IAccessible2, IAccessible2_Impl};

// Not agile: it reads the control with a send only the window's own thread may make, so every call must
// come through a proxy onto that thread. The handle link is atomic because 0.101's #[implement] requires
// Send + Sync of every object, and `Server`'s drop cuts the link from whichever thread drops it.
#[implement(
    IAccessible2,
    IAccessible,
    IServiceProvider,
    IAccIdentity,
    Agile = false
)]
pub struct Accessible {
    hwnd: AtomicIsize,
    /// An item's own object: its index and the window's object, whose window link `Server`'s drop cuts for both.
    item: Option<(usize, ComObject<Accessible>)>,
    /// An item object's name and role when it was made: kept by a client past a reorder, it must not invoke
    /// whatever took its index.
    was: (String, u32),
}

impl Accessible {
    fn hwnd(&self) -> HWND {
        HWND(self.item.as_ref().map_or_else(
            || self.hwnd.load(Ordering::Relaxed),
            |(_, w)| w.hwnd.load(Ordering::Relaxed),
        ) as *mut std::ffi::c_void)
    }

    fn tree(&self) -> Result<(HWND, Tree)> {
        let hwnd = self.hwnd();
        tree_of(hwnd).map(|t| (hwnd, t)).ok_or_else(|| CO_E_OBJNOTCONNECTED.into())
    }

    /// `v`'s item: on the window's object 0 is the object itself and 1..=n the items; on an item's object 0 is the item.
    fn kid(&self, v: &VARIANT, n: usize) -> Result<Option<usize>> {
        match (&self.item, child(v, n)?) {
            (None, k) => Ok(k),
            (Some((i, _)), None) if *i < n => Ok(Some(*i)),
            _ => Err(E_INVALIDARG.into()),
        }
    }

    fn client_rect(hwnd: HWND) -> RECT {
        let mut r = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut r) };
        r
    }

    fn state_of(hwnd: HWND, tree: &Tree, item: Option<usize>) -> u32 {
        let focused = unsafe { GetFocus() } == hwnd;
        match item {
            None => {
                let mut s = 0;
                if tree.focusable {
                    s |= STATE_SYSTEM_FOCUSABLE.0;
                }
                if focused {
                    s |= STATE_SYSTEM_FOCUSED;
                }
                if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                    s |= STATE_SYSTEM_INVISIBLE.0;
                }
                if !unsafe { IsWindowEnabled(hwnd) }.as_bool() {
                    s |= STATE_SYSTEM_UNAVAILABLE.0;
                }
                s
            }
            Some(i) => {
                let it = &tree.items[i];
                let mut s = it.state;
                let c = Self::client_rect(hwnd);
                let r = it.rect;
                let hit =
                    r.left < c.right && r.right > c.left && r.top < c.bottom && r.bottom > c.top;
                if s & STATE_SYSTEM_INVISIBLE.0 == 0 && !hit {
                    s |= STATE_SYSTEM_OFFSCREEN.0;
                }
                if tree.focusable {
                    s |= STATE_SYSTEM_FOCUSABLE.0;
                    if items_focused(hwnd) && tree.focus == Some(i) {
                        s |= STATE_SYSTEM_FOCUSED;
                    }
                }
                s
            }
        }
    }
}

/// Whether the keyboard is on the control's items: in its window, or in a child window that drives them (the
/// command palette's search box moves the highlighted row and keeps the focus).
fn items_focused(hwnd: HWND) -> bool {
    let f = unsafe { GetFocus() };
    f == hwnd || unsafe { IsChild(hwnd, f) }.as_bool()
}

/// VT_I4 0 = the object itself, 1..=n = items, anything else is invalid.
fn child(v: &VARIANT, n: usize) -> Result<Option<usize>> {
    if v.vt() != VT_I4 {
        return Err(E_INVALIDARG.into());
    }
    let id = unsafe { v.Anonymous.Anonymous.Anonymous.lVal };
    match id {
        0 => Ok(None),
        1.. if id as usize <= n => Ok(Some(id as usize - 1)),
        _ => Err(E_INVALIDARG.into()),
    }
}

/// Item `i`'s own object. The window's object hands these out wherever MSAA names a child (accFocus, accSelection,
/// accHitTest, accNavigate), so a client never ends up with a child id that has no IAccessible2.
fn item_object(window: ComObject<Accessible>, t: &Tree, i: usize) -> Result<IDispatch> {
    let was = t.items.get(i).map(|it| (it.name.clone(), it.role)).unwrap_or_default();
    ComObject::new(Accessible {
        hwnd: AtomicIsize::new(0),
        item: Some((i, window)),
        was,
    })
    .to_interface::<IAccessible>()
    .cast()
}

fn empty() -> Result<VARIANT> {
    Ok(VARIANT::default())
}

impl IDispatch_Impl for Accessible_Impl {
    fn GetTypeInfoCount(&self) -> Result<u32> {
        Ok(0)
    }
    fn GetTypeInfo(&self, _: u32, _: u32) -> Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }
    fn GetIDsOfNames(
        &self,
        _: *const GUID,
        _: *const windows::core::PCWSTR,
        _: u32,
        _: u32,
        _: *mut i32,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Invoke(
        &self,
        _: i32,
        _: *const GUID,
        _: u32,
        _: windows::Win32::System::Com::DISPATCH_FLAGS,
        _: *const windows::Win32::System::Com::DISPPARAMS,
        _: *mut VARIANT,
        _: *mut windows::Win32::System::Com::EXCEPINFO,
        _: *mut u32,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

#[allow(non_snake_case, clippy::not_unsafe_ptr_arg_deref)] // COM vtable method: the signature is fixed by IAccessible_Impl
impl IAccessible_Impl for Accessible_Impl {
    fn accParent(&self) -> Result<IDispatch> {
        let (hwnd, _) = self.tree()?;
        if let Some((_, w)) = &self.item {
            return w.to_interface::<IAccessible>().cast();
        }
        let mut p = std::ptr::null_mut();
        unsafe {
            AccessibleObjectFromWindow(hwnd, OBJID_WINDOW.0 as u32, &IDispatch::IID, &mut p)?
        };
        Ok(unsafe { IDispatch::from_raw(p) })
    }

    fn accChildCount(&self) -> Result<i32> {
        let n = self.tree()?.1.items.len();
        Ok(if self.item.is_some() { 0 } else { n as i32 })
    }

    fn get_accChild(&self, varchild: &VARIANT) -> Result<IDispatch> {
        let (_, t) = self.tree()?;
        match (&self.item, child(varchild, t.items.len())?) {
            // A whole object, not a simple element: IAccessible2 has no child ids.
            (None, Some(i)) => item_object(self.to_object(), &t, i),
            _ => Err(E_INVALIDARG.into()),
        }
    }

    fn get_accName(&self, varchild: &VARIANT) -> Result<BSTR> {
        let (_, t) = self.tree()?;
        Ok(match self.kid(varchild, t.items.len())? {
            None => BSTR::from(t.name.as_str()),
            Some(i) => BSTR::from(t.items[i].name.as_str()),
        })
    }

    fn get_accValue(&self, _: &VARIANT) -> Result<BSTR> {
        Err(DISP_E_MEMBERNOTFOUND.into())
    }

    fn get_accDescription(&self, varchild: &VARIANT) -> Result<BSTR> {
        let (_, t) = self.tree()?;
        Ok(match self.kid(varchild, t.items.len())? {
            None => BSTR::new(),
            Some(i) => BSTR::from(t.items[i].description.as_str()),
        })
    }

    fn get_accRole(&self, varchild: &VARIANT) -> Result<VARIANT> {
        let (_, t) = self.tree()?;
        Ok(VARIANT::from(match self.kid(varchild, t.items.len())? {
            None => t.role,
            Some(i) => t.items[i].role,
        } as i32))
    }

    fn get_accState(&self, varchild: &VARIANT) -> Result<VARIANT> {
        let (hwnd, t) = self.tree()?;
        let item = self.kid(varchild, t.items.len())?;
        Ok(VARIANT::from(Accessible::state_of(hwnd, &t, item) as i32))
    }

    fn get_accHelp(&self, _: &VARIANT) -> Result<BSTR> {
        Err(DISP_E_MEMBERNOTFOUND.into())
    }

    fn get_accHelpTopic(&self, _: *mut BSTR, _: &VARIANT) -> Result<i32> {
        Err(DISP_E_MEMBERNOTFOUND.into())
    }

    fn get_accKeyboardShortcut(&self, varchild: &VARIANT) -> Result<BSTR> {
        let (_, t) = self.tree()?;
        match self.kid(varchild, t.items.len())? {
            Some(i) if !t.items[i].shortcut.is_empty() => {
                Ok(BSTR::from(t.items[i].shortcut.as_str()))
            }
            _ => Err(DISP_E_MEMBERNOTFOUND.into()),
        }
    }

    fn accFocus(&self) -> Result<VARIANT> {
        let (hwnd, t) = self.tree()?;
        if !items_focused(hwnd) {
            return empty();
        }
        let f = t.focus.filter(|&f| f < t.items.len());
        match &self.item {
            None => Ok(match f {
                Some(i) => VARIANT::from(item_object(self.to_object(), &t, i)?),
                None => VARIANT::from(0),
            }),
            Some((i, _)) if f == Some(*i) => Ok(VARIANT::from(0)),
            Some(_) => empty(),
        }
    }

    fn accSelection(&self) -> Result<VARIANT> {
        let (_, t) = self.tree()?;
        if self.item.is_some() {
            return empty();
        }
        let sel = |i: usize| t.items.get(i).is_some_and(|it| it.state & STATE_SYSTEM_SELECTED != 0);
        // shortcut: one child even when several are selected (Home Ctrl+A); return an IEnumVARIANT when a reader needs the whole selection
        let pick = match t.focus {
            Some(f) if sel(f) => Some(f),
            _ => (0..t.items.len()).find(|&i| sel(i)),
        };
        match pick {
            Some(i) => Ok(VARIANT::from(item_object(self.to_object(), &t, i)?)),
            None => empty(),
        }
    }

    fn get_accDefaultAction(&self, varchild: &VARIANT) -> Result<BSTR> {
        let (_, t) = self.tree()?;
        match self.kid(varchild, t.items.len())? {
            Some(i) if !t.items[i].action.is_empty() => Ok(BSTR::from(t.items[i].action)),
            _ => Err(DISP_E_MEMBERNOTFOUND.into()),
        }
    }

    fn accSelect(&self, _: i32, _: &VARIANT) -> Result<()> {
        Err(DISP_E_MEMBERNOTFOUND.into())
    }

    fn accLocation(
        &self,
        pxleft: *mut i32,
        pytop: *mut i32,
        pcxwidth: *mut i32,
        pcyheight: *mut i32,
        varchild: &VARIANT,
    ) -> Result<()> {
        let (hwnd, t) = self.tree()?;
        let (x, y, w, h) = match self.kid(varchild, t.items.len())? {
            None => {
                let mut r = RECT::default();
                unsafe { GetWindowRect(hwnd, &mut r)? };
                (r.left, r.top, r.right - r.left, r.bottom - r.top)
            }
            Some(i) => {
                let r = t.items[i].rect;
                let (mut p, mut q) = (
                    POINT {
                        x: r.left,
                        y: r.top,
                    },
                    POINT {
                        x: r.right,
                        y: r.top,
                    },
                );
                let _ = unsafe { (ClientToScreen(hwnd, &mut p), ClientToScreen(hwnd, &mut q)) };
                // A mirrored (right-to-left) window's client left is the item's screen right.
                (p.x.min(q.x), p.y, r.right - r.left, r.bottom - r.top)
            }
        };
        unsafe {
            *pxleft = x;
            *pytop = y;
            *pcxwidth = w;
            *pcyheight = h;
        }
        Ok(())
    }

    fn accNavigate(&self, navdir: i32, varstart: &VARIANT) -> Result<VARIANT> {
        let (_, t) = self.tree()?;
        let n = t.items.len();
        if let Some((i, w)) = &self.item {
            // An item's object steps to its siblings' objects, as NVDA's object navigation asks it.
            self.kid(varstart, n)?;
            return match navdir as u32 {
                NAVDIR_NEXT if i + 1 < n => Ok(VARIANT::from(item_object(w.clone(), &t, i + 1)?)),
                NAVDIR_PREVIOUS if *i > 0 => Ok(VARIANT::from(item_object(w.clone(), &t, i - 1)?)),
                _ => empty(),
            };
        }
        let id = match (navdir as u32, child(varstart, n)?) {
            (NAVDIR_FIRSTCHILD, None) if n > 0 => 1,
            (NAVDIR_LASTCHILD, None) if n > 0 => n as i32,
            (NAVDIR_NEXT, Some(i)) if i + 1 < n => i as i32 + 2,
            (NAVDIR_PREVIOUS, Some(i)) if i > 0 => i as i32,
            _ => return empty(),
        };
        Ok(VARIANT::from(item_object(
            self.to_object(),
            &t,
            id as usize - 1,
        )?))
    }

    fn accHitTest(&self, xleft: i32, ytop: i32) -> Result<VARIANT> {
        let (hwnd, t) = self.tree()?;
        let mut wr = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut wr)? };
        if xleft < wr.left || xleft >= wr.right || ytop < wr.top || ytop >= wr.bottom {
            return empty();
        }
        let mut p = POINT { x: xleft, y: ytop };
        let _ = unsafe { ScreenToClient(hwnd, &mut p) };
        let hit = t.items.iter().position(|it| {
            let r = it.rect;
            it.state & STATE_SYSTEM_INVISIBLE.0 == 0
                && p.x >= r.left
                && p.x < r.right
                && p.y >= r.top
                && p.y < r.bottom
        });
        match &self.item {
            None => Ok(match hit {
                Some(i) => VARIANT::from(item_object(self.to_object(), &t, i)?),
                None => VARIANT::from(0),
            }),
            Some((i, _)) if hit == Some(*i) => Ok(VARIANT::from(0)),
            Some(_) => empty(),
        }
    }

    fn accDoDefaultAction(&self, varchild: &VARIANT) -> Result<()> {
        let (hwnd, t) = self.tree()?;
        match self.kid(varchild, t.items.len())? {
            Some(i)
                if self.item.is_some()
                    && (t.items[i].name.as_str(), t.items[i].role)
                        != (self.was.0.as_str(), self.was.1) =>
            {
                Err(CO_E_OBJNOTCONNECTED.into())
            }
            Some(i)
                if !t.items[i].action.is_empty()
                    && t.items[i].state & STATE_SYSTEM_UNAVAILABLE.0 == 0 =>
            {
                // Posted, never sent: a click can open a menu or a modal loop and would block the client's call.
                unsafe { PostMessageW(Some(hwnd), WM_ACC_INVOKE, WPARAM(i), LPARAM(0)) }
            }
            _ => Err(DISP_E_MEMBERNOTFOUND.into()),
        }
    }

    fn put_accName(&self, _: &VARIANT, _: &BSTR) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn put_accValue(&self, _: &VARIANT, _: &BSTR) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)] // COM vtable method: the signature is fixed by IServiceProvider_Impl
impl IServiceProvider_Impl for Accessible_Impl {
    /// IAccessible2 is asked for as the IAccessible service; only an item's object has it (the window's object has
    /// child ids, which IAccessible2 cannot express).
    fn QueryService(
        &self,
        service: *const GUID,
        riid: *const GUID,
        out: *mut *mut std::ffi::c_void,
    ) -> Result<()> {
        if out.is_null() || service.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe { out.write(std::ptr::null_mut()) };
        if self.item.is_none() || unsafe { *service } != IAccessible::IID {
            return Err(E_NOINTERFACE.into());
        }
        unsafe { self.to_object().to_interface::<IUnknown>().query(riid, out).ok() }
    }
}

#[allow(clippy::not_unsafe_ptr_arg_deref)] // COM vtable method: the signature is fixed by IAccIdentity_Impl
impl IAccIdentity_Impl for Accessible_Impl {
    /// The (window, OBJID_CLIENT, child id) an item's object stands for, so annotations (PositionInSet) still find it.
    fn GetIdentityString(&self, child: u32, out: *mut *mut u8, len: *mut u32) -> Result<()> {
        use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
        let id = self.item.as_ref().map_or(child, |(i, _)| *i as u32 + 1);
        let svc: IAccPropServices =
            unsafe { CoCreateInstance(&CAccPropServices, None, CLSCTX_INPROC_SERVER)? };
        unsafe { svc.ComposeHwndIdentityString(self.hwnd(), OBJID_CLIENT.0 as u32, id, out, len) }
    }
}

/// Writes `v` through `p` and answers S_OK, or E_POINTER for a null `p`.
fn put<T>(p: *mut T, v: T) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    unsafe { p.write(v) };
    S_OK
}

#[allow(non_snake_case)]
impl IAccessible2_Impl for Accessible_Impl {
    unsafe fn nRelations(&self, n: *mut i32) -> HRESULT {
        put(n, 0)
    }
    unsafe fn relation(&self, _: i32, relation: *mut *mut std::ffi::c_void) -> HRESULT {
        if put(relation, std::ptr::null_mut()).is_err() {
            E_POINTER
        } else {
            E_INVALIDARG
        }
    }
    unsafe fn relations(&self, _: i32, _: *mut *mut std::ffi::c_void, n: *mut i32) -> HRESULT {
        if put(n, 0).is_err() {
            E_POINTER
        } else {
            S_FALSE
        }
    }
    unsafe fn role(&self, role: *mut i32) -> HRESULT {
        match self.tree() {
            Ok((_, t)) => put(
                role,
                self.item
                    .as_ref()
                    .and_then(|(i, _)| t.items.get(*i))
                    .map_or(t.role, |it| it.role) as i32,
            ),
            Err(e) => e.code(),
        }
    }
    unsafe fn scrollTo(&self, _: i32) -> HRESULT {
        E_NOTIMPL
    }
    unsafe fn scrollToPoint(&self, _: i32, _: i32, _: i32) -> HRESULT {
        E_NOTIMPL
    }
    /// (level, size, position), 0 for "none": the set `position` defines, as UI Automation clients read it.
    unsafe fn groupPosition(&self, level: *mut i32, similar: *mut i32, at: *mut i32) -> HRESULT {
        if level.is_null() || similar.is_null() || at.is_null() {
            return E_POINTER;
        }
        let (_, t) = match self.tree() {
            Ok(x) => x,
            Err(e) => return e.code(),
        };
        let (pos, size) = self
            .item
            .as_ref()
            .filter(|(i, _)| *i < t.items.len())
            .and_then(|(i, _)| position(&t.items, *i))
            .unwrap_or((0, 0));
        unsafe {
            (
                level.write(0),
                similar.write(size as i32),
                at.write(pos as i32),
            )
        };
        if size == 0 { S_FALSE } else { S_OK }
    }
    unsafe fn states(&self, states: *mut i32) -> HRESULT {
        put(states, 0)
    }
    unsafe fn extendedRole(&self, role: *mut BSTR) -> HRESULT {
        if put(role, BSTR::new()).is_err() {
            E_POINTER
        } else {
            S_FALSE
        }
    }
    unsafe fn localizedExtendedRole(&self, role: *mut BSTR) -> HRESULT {
        if put(role, BSTR::new()).is_err() {
            E_POINTER
        } else {
            S_FALSE
        }
    }
    unsafe fn nExtendedStates(&self, n: *mut i32) -> HRESULT {
        put(n, 0)
    }
    unsafe fn extendedStates(&self, _: i32, states: *mut *mut BSTR, n: *mut i32) -> HRESULT {
        if put(states, std::ptr::null_mut()).is_err() || put(n, 0).is_err() {
            E_POINTER
        } else {
            S_FALSE
        }
    }
    unsafe fn localizedExtendedStates(
        &self,
        _: i32,
        states: *mut *mut BSTR,
        n: *mut i32,
    ) -> HRESULT {
        if put(states, std::ptr::null_mut()).is_err() || put(n, 0).is_err() {
            E_POINTER
        } else {
            S_FALSE
        }
    }
    /// The item's MSAA child id: NVDA makes an object's event parameters from it, so it matches the WinEvents we send.
    unsafe fn uniqueID(&self, id: *mut i32) -> HRESULT {
        put(id, child_id(self.item.as_ref().map(|(i, _)| *i)))
    }
    unsafe fn windowHandle(&self, hwnd: *mut HWND) -> HRESULT {
        put(hwnd, self.hwnd())
    }
    unsafe fn indexInParent(&self, index: *mut i32) -> HRESULT {
        match &self.item {
            Some((i, _)) => put(index, *i as i32),
            None => {
                if put(index, -1).is_err() {
                    E_POINTER
                } else {
                    S_FALSE
                }
            }
        }
    }
    unsafe fn locale(&self, locale: *mut [BSTR; 3]) -> HRESULT {
        if put(locale, Default::default()).is_err() {
            E_POINTER
        } else {
            E_NOTIMPL
        }
    }
    unsafe fn attributes(&self, attributes: *mut BSTR) -> HRESULT {
        if put(attributes, BSTR::new()).is_err() {
            E_POINTER
        } else {
            S_FALSE
        }
    }
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
