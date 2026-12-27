//! The parts of libxkbcommon that the display backends use, loaded at runtime.
//!
//! An app built with GPUI then needs no keyboard libraries to link or to start, only to open a
//! window. [`Context::new`] loads libxkbcommon and reports an error if it is missing. Every other
//! object comes from a context, so nothing after that can find the library missing.

use std::{
    ffi::{CStr, CString, OsStr, c_char, c_int},
    marker::{PhantomData, PhantomPinned},
    os::unix::ffi::OsStrExt as _,
    ptr::NonNull,
    sync::OnceLock,
};

use anyhow::{Context as _, Result, anyhow};
use libloading::Library;

pub(crate) use xkeysym::{KeyCode as Keycode, Keysym};

pub(crate) type ModMask = u32;
type LayoutIndex = u32;
pub(crate) type StateComponent = u32;

#[cfg(feature = "x11")]
pub(crate) const STATE_MODS_LATCHED: StateComponent = 1 << 1;
#[cfg(feature = "x11")]
pub(crate) const STATE_MODS_LOCKED: StateComponent = 1 << 2;
pub(crate) const STATE_MODS_EFFECTIVE: StateComponent = 1 << 3;
#[cfg(feature = "x11")]
pub(crate) const STATE_LAYOUT_DEPRESSED: StateComponent = 1 << 4;
#[cfg(feature = "x11")]
pub(crate) const STATE_LAYOUT_LATCHED: StateComponent = 1 << 5;
#[cfg(feature = "x11")]
pub(crate) const STATE_LAYOUT_LOCKED: StateComponent = 1 << 6;
pub(crate) const STATE_LAYOUT_EFFECTIVE: StateComponent = 1 << 7;

pub(crate) const MOD_NAME_SHIFT: &CStr = c"Shift";
pub(crate) const MOD_NAME_CAPS: &CStr = c"Lock";
pub(crate) const MOD_NAME_CTRL: &CStr = c"Control";
pub(crate) const MOD_NAME_ALT: &CStr = c"Mod1";
pub(crate) const MOD_NAME_LOGO: &CStr = c"Mod4";

/// Flags for [`Context::new`].
#[derive(Clone, Copy)]
#[repr(u32)]
pub(crate) enum ContextFlags {
    #[cfg(test)]
    None = 0,
    NoDefaultIncludes = 1 << 0,
}

const KEYMAP_COMPILE_NO_FLAGS: u32 = 0;
#[cfg(any(test, feature = "wayland"))]
const KEYMAP_FORMAT_TEXT_V1: u32 = 1;
const COMPOSE_COMPILE_NO_FLAGS: u32 = 0;
const COMPOSE_STATE_NO_FLAGS: u32 = 0;

macro_rules! opaque_types {
    ($($name:ident)*) => {
        $(
            #[repr(C)]
            struct $name {
                _data: [u8; 0],
                _marker: PhantomData<(*mut u8, PhantomPinned)>,
            }
        )*
    };
}

opaque_types! { RawContext RawKeymap RawState RawComposeTable RawComposeState }

#[cfg(test)]
#[repr(C)]
struct RuleNames {
    rules: *const c_char,
    model: *const c_char,
    layout: *const c_char,
    variant: *const c_char,
    options: *const c_char,
}

/// Defines a table of a library's functions, and `NAME::get` to load it once for the process.
macro_rules! library {
    (
        $(#[$attribute:meta])*
        struct $library:ident($files:expr);
        $(
            $(#[$function_attribute:meta])*
            fn $function:ident($($argument:ty),* $(,)?) $(-> $result:ty)?;
        )*
    ) => {
        $(#[$attribute])*
        struct $library {
            $(
                $(#[$function_attribute])*
                $function: unsafe extern "C" fn($($argument),*) $(-> $result)?,
            )*
            /// Keeps the functions loaded.
            _library: Library,
        }

        impl $library {
            fn get() -> Result<&'static Self> {
                static LOADED: OnceLock<Result<$library>> = OnceLock::new();
                LOADED
                    .get_or_init(|| {
                        let library = open_library(&$files)?;
                        Ok(Self {
                            $(
                                $(#[$function_attribute])*
                                // SAFETY: The type is that of the function's C declaration, and
                                // the pointer is stored beside the library that it points into.
                                $function: *unsafe {
                                    library.get(concat!(stringify!($function), "\0").as_bytes())
                                }
                                .with_context(|| format!("{} is too old for GPUI", $files[0]))?,
                            )*
                            _library: library,
                        })
                    })
                    .as_ref()
                    .map_err(|error| anyhow!("{error:#}"))
            }
        }
    };
}

/// Opens the first of `files` that the dynamic loader finds.
fn open_library(files: &[&str]) -> Result<Library> {
    let mut first_error = None;
    for file in files {
        // SAFETY: These are the system's keyboard libraries, whose initializers have no
        // preconditions.
        match unsafe { Library::new(file) } {
            Ok(library) => return Ok(library),
            Err(error) => first_error = first_error.or(Some(error)),
        }
    }
    let file = files.first().context("no library to load")?;
    let error = first_error.context("no library to load")?;
    Err(error).with_context(|| format!("failed to load {file}, which GPUI needs for the keyboard"))
}

library! {
    struct Xkb(["libxkbcommon.so.0", "libxkbcommon.so"]);

    fn xkb_keysym_get_name(u32, *mut c_char, usize) -> c_int;

    fn xkb_context_new(u32) -> *mut RawContext;
    fn xkb_context_unref(*mut RawContext);

    #[cfg(test)]
    fn xkb_keymap_new_from_names(*mut RawContext, *const RuleNames, u32) -> *mut RawKeymap;
    #[cfg(any(test, feature = "wayland"))]
    fn xkb_keymap_new_from_buffer(*mut RawContext, *const c_char, usize, u32, u32) -> *mut RawKeymap;
    fn xkb_keymap_ref(*mut RawKeymap) -> *mut RawKeymap;
    fn xkb_keymap_unref(*mut RawKeymap);
    #[cfg(test)]
    fn xkb_keymap_get_as_string(*mut RawKeymap, u32) -> *mut c_char;
    fn xkb_keymap_layout_get_name(*mut RawKeymap, LayoutIndex) -> *const c_char;
    #[cfg(test)]
    fn xkb_keymap_mod_get_index(*mut RawKeymap, *const c_char) -> u32;
    #[cfg(test)]
    fn xkb_keymap_key_by_name(*mut RawKeymap, *const c_char) -> u32;

    fn xkb_state_new(*mut RawKeymap) -> *mut RawState;
    fn xkb_state_unref(*mut RawState);
    fn xkb_state_get_keymap(*mut RawState) -> *mut RawKeymap;
    fn xkb_state_update_mask(
        *mut RawState,
        ModMask,
        ModMask,
        ModMask,
        LayoutIndex,
        LayoutIndex,
        LayoutIndex,
    ) -> StateComponent;
    fn xkb_state_key_get_utf8(*mut RawState, u32, *mut c_char, usize) -> c_int;
    fn xkb_state_key_get_utf32(*mut RawState, u32) -> u32;
    fn xkb_state_key_get_one_sym(*mut RawState, u32) -> u32;
    fn xkb_state_mod_name_is_active(*mut RawState, *const c_char, StateComponent) -> c_int;
    #[cfg(feature = "x11")]
    fn xkb_state_serialize_mods(*mut RawState, StateComponent) -> ModMask;
    fn xkb_state_serialize_layout(*mut RawState, StateComponent) -> LayoutIndex;

    fn xkb_compose_table_new_from_locale(*mut RawContext, *const c_char, u32) -> *mut RawComposeTable;
    fn xkb_compose_table_unref(*mut RawComposeTable);
    fn xkb_compose_state_new(*mut RawComposeTable, u32) -> *mut RawComposeState;
    fn xkb_compose_state_unref(*mut RawComposeState);
    fn xkb_compose_state_feed(*mut RawComposeState, u32) -> c_int;
    fn xkb_compose_state_reset(*mut RawComposeState);
    fn xkb_compose_state_get_status(*mut RawComposeState) -> c_int;
    fn xkb_compose_state_get_utf8(*mut RawComposeState, *mut c_char, usize) -> c_int;
    fn xkb_compose_state_get_one_sym(*mut RawComposeState) -> u32;
}

/// Reads text from a function that, like `snprintf`, fills a buffer and returns the full length.
/// Text that doesn't fit is cut short.
fn read_text(read: impl FnOnce(*mut c_char, usize) -> c_int) -> String {
    // Enough for any keysym name or composed text.
    let mut buffer = [0_u8; 256];
    let length = read(buffer.as_mut_ptr().cast(), buffer.len());
    // The last byte that was written is a NUL.
    let length = usize::try_from(length).unwrap_or(0).min(buffer.len() - 1);
    String::from_utf8_lossy(&buffer[..length]).into_owned()
}

pub(crate) fn keysym_get_name(keysym: Keysym) -> String {
    // A keysym comes from a keyboard state, so the library is loaded.
    let Ok(xkb) = Xkb::get() else {
        return String::new();
    };
    read_text(|buffer, size| {
        // SAFETY: `buffer` is valid for writes of `size` bytes.
        unsafe { (xkb.xkb_keysym_get_name)(keysym.raw(), buffer, size) }
    })
}

/// Creates keymaps and compose states.
pub(crate) struct Context {
    xkb: &'static Xkb,
    /// Owns one reference.
    ptr: NonNull<RawContext>,
}

impl Context {
    /// Loads libxkbcommon if needed.
    pub(crate) fn new(flags: ContextFlags) -> Result<Self> {
        let xkb = Xkb::get()?;
        // SAFETY: The function has no preconditions.
        let ptr = unsafe { (xkb.xkb_context_new)(flags as u32) };
        let ptr = NonNull::new(ptr).context("libxkbcommon failed to create an XKB context")?;
        Ok(Self { xkb, ptr })
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: This releases the reference that `self` owns.
        unsafe { (self.xkb.xkb_context_unref)(self.ptr.as_ptr()) }
    }
}

pub(crate) struct Keymap {
    xkb: &'static Xkb,
    /// Owns one reference.
    ptr: NonNull<RawKeymap>,
}

impl Keymap {
    /// Compiles a keymap in the XKB text format, which must not contain a NUL byte.
    #[cfg(any(test, feature = "wayland"))]
    pub(crate) fn new_from_buffer(context: &Context, text: &[u8]) -> Result<Self> {
        let xkb = context.xkb;
        // SAFETY: The context is valid, and libxkbcommon reads only `text.len()` bytes of `text`,
        // which outlives the call.
        let ptr = unsafe {
            (xkb.xkb_keymap_new_from_buffer)(
                context.ptr.as_ptr(),
                text.as_ptr().cast(),
                text.len(),
                KEYMAP_FORMAT_TEXT_V1,
                KEYMAP_COMPILE_NO_FLAGS,
            )
        };
        let ptr = NonNull::new(ptr).context("libxkbcommon could not compile the keymap")?;
        Ok(Self { xkb, ptr })
    }

    /// Returns an empty name for a layout that is out of range or has no name.
    pub(crate) fn layout_get_name(&self, layout: LayoutIndex) -> &str {
        // SAFETY: The keymap is valid, and any index is allowed.
        let name = unsafe { (self.xkb.xkb_keymap_layout_get_name)(self.ptr.as_ptr(), layout) };
        if name.is_null() {
            return "";
        }
        // SAFETY: A non-null name is a C string that the keymap owns. Keymaps don't change, and
        // the returned borrow keeps this one alive.
        let name = unsafe { CStr::from_ptr(name) };
        name.to_str().unwrap_or_default()
    }
}

#[cfg(test)]
impl Keymap {
    /// Compiles a keymap from the keyboard definitions installed on this system.
    pub(crate) fn new_from_names(layouts: &str, variants: &str) -> Self {
        let context = Context::new(ContextFlags::None).expect("XKB context");
        let xkb = context.xkb;
        let layouts = CString::new(layouts).expect("layout names");
        let variants = CString::new(variants).expect("variant names");
        let names = RuleNames {
            rules: c"".as_ptr(),
            model: c"pc105".as_ptr(),
            layout: layouts.as_ptr(),
            variant: variants.as_ptr(),
            options: std::ptr::null(),
        };
        // SAFETY: The context is valid, and the names are C strings that outlive the call.
        let ptr = unsafe {
            (xkb.xkb_keymap_new_from_names)(context.ptr.as_ptr(), &names, KEYMAP_COMPILE_NO_FLAGS)
        };
        let ptr = NonNull::new(ptr).expect("test keymap should compile");
        Self { xkb, ptr }
    }

    pub(crate) fn get_as_string(&self) -> String {
        // SAFETY: The keymap is valid.
        let text = unsafe {
            (self.xkb.xkb_keymap_get_as_string)(self.ptr.as_ptr(), KEYMAP_FORMAT_TEXT_V1)
        };
        assert!(!text.is_null(), "keymap should have a text form");
        // SAFETY: `text` is a C string that we own.
        let string = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: libxkbcommon allocated `text` with `malloc` and leaves freeing it to us.
        unsafe { libc::free(text.cast()) };
        string
    }

    pub(crate) fn mod_get_index(&self, name: &CStr) -> u32 {
        // SAFETY: The keymap is valid, and `name` is a C string.
        unsafe { (self.xkb.xkb_keymap_mod_get_index)(self.ptr.as_ptr(), name.as_ptr()) }
    }

    pub(crate) fn key_by_name(&self, name: &str) -> Option<Keycode> {
        const KEYCODE_INVALID: u32 = u32::MAX;
        let name = CString::new(name).expect("key name");
        // SAFETY: The keymap is valid, and `name` is a C string.
        let code = unsafe { (self.xkb.xkb_keymap_key_by_name)(self.ptr.as_ptr(), name.as_ptr()) };
        (code != KEYCODE_INVALID).then(|| Keycode::new(code))
    }
}

impl Drop for Keymap {
    fn drop(&mut self) {
        // SAFETY: This releases the reference that `self` owns.
        unsafe { (self.xkb.xkb_keymap_unref)(self.ptr.as_ptr()) }
    }
}

/// The active modifiers and layout of a keyboard.
pub(crate) struct State {
    xkb: &'static Xkb,
    /// Owns one reference.
    ptr: NonNull<RawState>,
}

impl State {
    pub(crate) fn new(keymap: &Keymap) -> Self {
        let xkb = keymap.xkb;
        // SAFETY: The keymap is valid. The new state holds its own reference to it.
        let ptr = unsafe { (xkb.xkb_state_new)(keymap.ptr.as_ptr()) };
        let ptr = NonNull::new(ptr).expect("libxkbcommon ran out of memory for a keyboard state");
        Self { xkb, ptr }
    }

    pub(crate) fn get_keymap(&self) -> Keymap {
        // SAFETY: The state is valid. It keeps a non-null keymap for as long as it lives, and
        // the returned `Keymap` gets a reference of its own.
        let ptr = unsafe {
            let keymap = (self.xkb.xkb_state_get_keymap)(self.ptr.as_ptr());
            NonNull::new_unchecked((self.xkb.xkb_keymap_ref)(keymap))
        };
        Keymap { xkb: self.xkb, ptr }
    }

    /// Returns the components that changed.
    pub(crate) fn update_mask(
        &mut self,
        depressed_mods: ModMask,
        latched_mods: ModMask,
        locked_mods: ModMask,
        depressed_layout: LayoutIndex,
        latched_layout: LayoutIndex,
        locked_layout: LayoutIndex,
    ) -> StateComponent {
        // SAFETY: The state is valid, and any masks and layouts are allowed.
        unsafe {
            (self.xkb.xkb_state_update_mask)(
                self.ptr.as_ptr(),
                depressed_mods,
                latched_mods,
                locked_mods,
                depressed_layout,
                latched_layout,
                locked_layout,
            )
        }
    }

    pub(crate) fn key_get_utf8(&self, key: Keycode) -> String {
        read_text(|buffer, size| {
            // SAFETY: The state is valid, any keycode is allowed, and `buffer` is valid for
            // writes of `size` bytes.
            unsafe { (self.xkb.xkb_state_key_get_utf8)(self.ptr.as_ptr(), key.raw(), buffer, size) }
        })
    }

    pub(crate) fn key_get_utf32(&self, key: Keycode) -> u32 {
        // SAFETY: The state is valid, and any keycode is allowed.
        unsafe { (self.xkb.xkb_state_key_get_utf32)(self.ptr.as_ptr(), key.raw()) }
    }

    pub(crate) fn key_get_one_sym(&self, key: Keycode) -> Keysym {
        // SAFETY: The state is valid, and any keycode is allowed.
        let keysym = unsafe { (self.xkb.xkb_state_key_get_one_sym)(self.ptr.as_ptr(), key.raw()) };
        Keysym::new(keysym)
    }

    pub(crate) fn mod_name_is_active(&self, name: &CStr, components: StateComponent) -> bool {
        // SAFETY: The state is valid, and `name` is a C string.
        let active = unsafe {
            (self.xkb.xkb_state_mod_name_is_active)(self.ptr.as_ptr(), name.as_ptr(), components)
        };
        // It is -1 when the keymap has no such modifier.
        active == 1
    }

    #[cfg(feature = "x11")]
    pub(crate) fn serialize_mods(&self, components: StateComponent) -> ModMask {
        // SAFETY: The state is valid.
        unsafe { (self.xkb.xkb_state_serialize_mods)(self.ptr.as_ptr(), components) }
    }

    pub(crate) fn serialize_layout(&self, components: StateComponent) -> LayoutIndex {
        // SAFETY: The state is valid.
        unsafe { (self.xkb.xkb_state_serialize_layout)(self.ptr.as_ptr(), components) }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: This releases the reference that `self` owns.
        unsafe { (self.xkb.xkb_state_unref)(self.ptr.as_ptr()) }
    }
}

/// How far a sequence of dead keys has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposeStatus {
    Nothing,
    Composing,
    Composed,
    Cancelled,
}

/// Combines dead keys and the keys after them.
pub(crate) struct ComposeState {
    xkb: &'static Xkb,
    /// Owns one reference.
    ptr: NonNull<RawComposeState>,
}

impl ComposeState {
    /// Returns `None` if the system has no compose sequences for `locale`.
    pub(crate) fn new_from_locale(context: &Context, locale: &OsStr) -> Option<Self> {
        let xkb = context.xkb;
        let locale = CString::new(locale.as_bytes()).ok()?;
        // SAFETY: The context is valid, and `locale` is a C string.
        let table = unsafe {
            (xkb.xkb_compose_table_new_from_locale)(
                context.ptr.as_ptr(),
                locale.as_ptr(),
                COMPOSE_COMPILE_NO_FLAGS,
            )
        };
        let table = NonNull::new(table)?;
        // SAFETY: The table is valid. The new state holds its own reference to it, so ours can
        // be released.
        let ptr = unsafe {
            let ptr = (xkb.xkb_compose_state_new)(table.as_ptr(), COMPOSE_STATE_NO_FLAGS);
            (xkb.xkb_compose_table_unref)(table.as_ptr());
            ptr
        };
        NonNull::new(ptr).map(|ptr| Self { xkb, ptr })
    }

    pub(crate) fn feed(&mut self, keysym: Keysym) {
        // SAFETY: The state is valid, and any keysym is allowed.
        unsafe { (self.xkb.xkb_compose_state_feed)(self.ptr.as_ptr(), keysym.raw()) };
    }

    pub(crate) fn reset(&mut self) {
        // SAFETY: The state is valid.
        unsafe { (self.xkb.xkb_compose_state_reset)(self.ptr.as_ptr()) }
    }

    pub(crate) fn status(&self) -> ComposeStatus {
        // SAFETY: The state is valid.
        match unsafe { (self.xkb.xkb_compose_state_get_status)(self.ptr.as_ptr()) } {
            1 => ComposeStatus::Composing,
            2 => ComposeStatus::Composed,
            3 => ComposeStatus::Cancelled,
            _ => ComposeStatus::Nothing,
        }
    }

    pub(crate) fn utf8(&self) -> Option<String> {
        let text = read_text(|buffer, size| {
            // SAFETY: The state is valid, and `buffer` is valid for writes of `size` bytes.
            unsafe { (self.xkb.xkb_compose_state_get_utf8)(self.ptr.as_ptr(), buffer, size) }
        });
        (!text.is_empty()).then_some(text)
    }

    pub(crate) fn keysym(&self) -> Option<Keysym> {
        // SAFETY: The state is valid.
        let keysym = unsafe { (self.xkb.xkb_compose_state_get_one_sym)(self.ptr.as_ptr()) };
        (keysym != 0).then(|| Keysym::new(keysym))
    }
}

impl Drop for ComposeState {
    fn drop(&mut self) {
        // SAFETY: This releases the reference that `self` owns.
        unsafe { (self.xkb.xkb_compose_state_unref)(self.ptr.as_ptr()) }
    }
}

/// Keymaps read from an X server with libxkbcommon-x11.
#[cfg(feature = "x11")]
pub(crate) mod x11 {
    use std::ffi::c_void;

    use x11rb::xcb_ffi::XCBConnection;

    use super::*;

    pub(crate) const MIN_MAJOR_XKB_VERSION: u16 = 1;
    pub(crate) const MIN_MINOR_XKB_VERSION: u16 = 0;

    library! {
        struct XkbX11(["libxkbcommon-x11.so.0", "libxkbcommon-x11.so"]);

        fn xkb_x11_get_core_keyboard_device_id(*mut c_void) -> i32;
        fn xkb_x11_keymap_new_from_device(*mut RawContext, *mut c_void, i32, u32) -> *mut RawKeymap;
        fn xkb_x11_state_new_from_device(*mut RawKeymap, *mut c_void, i32) -> *mut RawState;
    }

    /// The X server's main keyboard.
    #[derive(Clone, Copy)]
    pub(crate) struct Keyboard {
        xkb_x11: &'static XkbX11,
        pub(crate) device: i32,
    }

    impl Keyboard {
        /// Loads libxkbcommon-x11 if needed.
        pub(crate) fn core(connection: &XCBConnection) -> Result<Self> {
            let xkb_x11 = XkbX11::get()?;
            // SAFETY: The connection is open.
            let device = unsafe {
                (xkb_x11.xkb_x11_get_core_keyboard_device_id)(raw_connection(connection))
            };
            anyhow::ensure!(device >= 0, "the X server has no core keyboard");
            Ok(Self { xkb_x11, device })
        }

        /// Reads the keyboard's current keymap, modifiers and layout.
        pub(crate) fn state(&self, context: &Context, connection: &XCBConnection) -> Result<State> {
            let xkb = context.xkb;
            let connection = raw_connection(connection);
            // SAFETY: The context is valid, and the connection is open.
            let keymap = unsafe {
                (self.xkb_x11.xkb_x11_keymap_new_from_device)(
                    context.ptr.as_ptr(),
                    connection,
                    self.device,
                    KEYMAP_COMPILE_NO_FLAGS,
                )
            };
            let keymap = Keymap {
                xkb,
                ptr: NonNull::new(keymap).context("failed to read the X server's keymap")?,
            };
            // SAFETY: The keymap is valid, and the connection is open. The new state holds its
            // own reference to the keymap.
            let state = unsafe {
                (self.xkb_x11.xkb_x11_state_new_from_device)(
                    keymap.ptr.as_ptr(),
                    connection,
                    self.device,
                )
            };
            let ptr =
                NonNull::new(state).context("failed to read the X server's keyboard state")?;
            Ok(State { xkb, ptr })
        }
    }

    fn raw_connection(connection: &XCBConnection) -> *mut c_void {
        connection.get_raw_xcb_connection().cast()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_library_is_an_error_that_names_it() {
        let error = open_library(&["libgpui-does-not-exist.so.0", "libgpui-neither.so"])
            .err()
            .expect("the library doesn't exist");
        assert_eq!(
            error.to_string(),
            "failed to load libgpui-does-not-exist.so.0, which GPUI needs for the keyboard"
        );
        assert_eq!(error.chain().count(), 2, "should keep the loader's reason");
    }

    #[test]
    fn missing_function_is_an_error_that_names_it() {
        library! {
            struct Incomplete(["libxkbcommon.so.0"]);
            #[allow(dead_code, reason = "loading it fails")]
            fn xkb_gpui_does_not_exist();
        }
        let error = Incomplete::get().err().expect("the function doesn't exist");
        let error = format!("{error:#}");
        assert!(error.contains("libxkbcommon.so.0 is too old"), "{error}");
        assert!(error.contains("xkb_gpui_does_not_exist"), "{error}");
    }

    #[test]
    fn layout_names_outlive_the_state_they_came_from() {
        let state = State::new(&Keymap::new_from_names("us,de", ""));
        let keymap = state.get_keymap();
        drop(state);
        assert_eq!(keymap.layout_get_name(0), "English (US)");
        assert_eq!(keymap.layout_get_name(1), "German");
        assert_eq!(keymap.layout_get_name(2), "");
    }

    #[test]
    fn update_mask_reports_what_changed() {
        let mut state = State::new(&Keymap::new_from_names("us,de", ""));
        let changes = state.update_mask(0, 0, 0, 0, 0, 1);
        assert_ne!(changes & STATE_LAYOUT_EFFECTIVE, 0);
        assert_eq!(changes & STATE_MODS_EFFECTIVE, 0);
        let changes = state.update_mask(1, 0, 0, 0, 0, 1);
        assert_eq!(changes & STATE_LAYOUT_EFFECTIVE, 0);
        assert_ne!(changes & STATE_MODS_EFFECTIVE, 0);
    }

    #[test]
    fn read_text_bounds_what_the_library_reports() {
        let fill = |length: c_int| {
            read_text(move |buffer, size| {
                // SAFETY: `read_text` passes a buffer of `size` bytes.
                unsafe { buffer.write_bytes(b'a', size - 1) };
                length
            })
        };
        assert_eq!(fill(-1), "");
        assert_eq!(fill(2), "aa");
        assert_eq!(fill(1000).len(), 255);
    }

    #[test]
    fn dead_keys_compose() {
        let context = Context::new(ContextFlags::NoDefaultIncludes).expect("XKB context");
        let mut compose = ComposeState::new_from_locale(&context, OsStr::new("en_US.UTF-8"))
            .expect("compose sequences for en_US.UTF-8");
        assert_eq!(compose.status(), ComposeStatus::Nothing);
        compose.feed(Keysym::dead_acute);
        assert_eq!(compose.status(), ComposeStatus::Composing);
        compose.feed(Keysym::e);
        assert_eq!(compose.status(), ComposeStatus::Composed);
        assert_eq!(compose.utf8().as_deref(), Some("é"));
        let name = compose.keysym().map(keysym_get_name);
        assert_eq!(name.as_deref(), Some("eacute"));
        compose.feed(Keysym::dead_acute);
        compose.feed(Keysym::F1);
        assert_eq!(compose.status(), ComposeStatus::Cancelled);
        assert_eq!(compose.utf8(), None);
    }
}
