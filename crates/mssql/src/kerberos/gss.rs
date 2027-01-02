//! Minimal bindings to the system GSSAPI (RFC 2744, sections 5.19 and 5.17).
//! The OS owns the credential cache and performs the Kerberos exchange.
//! This code never reads a keytab, a password or the user's ticket cache.

use libloading::Library;
use mssql_tds::security::{SecurityError, SspiAuthToken};
use std::{ffi::c_void, ptr, sync::OnceLock};

#[cfg(target_os = "linux")]
const LIBRARY: &str = "libgssapi_krb5.so.2";
#[cfg(target_os = "macos")]
const LIBRARY: &str = "/System/Library/Frameworks/GSS.framework/GSS";

const GSS_C_DELEG_FLAG: u32 = 1;
const GSS_C_MUTUAL_FLAG: u32 = 2;
const GSS_S_CONTINUE_NEEDED: u32 = 1;

// RFC 1964. Pass a Kerberos principal verbatim, preserving the TCP port.
const KRB5: &[u8] = b"\x2a\x86\x48\x86\xf7\x12\x01\x02\x02";
const KRB5_NT_PRINCIPAL_NAME: &[u8] = b"\x2a\x86\x48\x86\xf7\x12\x01\x02\x02\x01";

// Apple's GSS.framework preserves MIT's 2-byte struct packing on Intel
// (Heimdal lib/gssapi/gssapi/gssapi.h). On Apple Silicon and Linux the
// pointer after the 32-bit OID length has its normal C alignment.
#[repr(C)]
#[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), repr(packed(2)))]
struct Oid {
    length: u32,
    elements: *const u8,
}

#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
const _: () = assert!(std::mem::offset_of!(Oid, elements) == 4 && size_of::<Oid>() == 12);
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const _: () = assert!(std::mem::offset_of!(Oid, elements) == 8 && size_of::<Oid>() == 16);

impl Oid {
    fn new(bytes: &'static [u8]) -> Self {
        Self {
            length: bytes.len() as u32,
            elements: bytes.as_ptr(),
        }
    }
}

#[repr(C)]
#[cfg_attr(all(target_os = "macos", target_arch = "x86_64"), repr(packed(2)))]
#[derive(Default)]
struct Buffer {
    length: usize,
    value: *const u8,
}

impl Buffer {
    fn input(bytes: &[u8]) -> Self {
        Self {
            length: bytes.len(),
            value: bytes.as_ptr(),
        }
    }
}

type Handle = *mut c_void;
type Status = u32;
struct Api {
    import_name:
        unsafe extern "C" fn(*mut Status, *const Buffer, *const Oid, *mut Handle) -> Status,
    init_sec_context: unsafe extern "C" fn(
        *mut Status,
        Handle,
        *mut Handle,
        Handle,
        *const Oid,
        u32,
        u32,
        Handle,
        *const Buffer,
        *mut *const Oid,
        *mut Buffer,
        *mut u32,
        *mut u32,
    ) -> Status,
    delete_sec_context: unsafe extern "C" fn(*mut Status, *mut Handle, *mut Buffer) -> Status,
    release_name: unsafe extern "C" fn(*mut Status, *mut Handle) -> Status,
    release_buffer: unsafe extern "C" fn(*mut Status, *mut Buffer) -> Status,
    _library: Library,
}

impl Api {
    fn load() -> Result<Self, libloading::Error> {
        // SAFETY: use only the system GSSAPI library, never a profile path.
        // The RFC 2744 entry points use the C ABI above. Keep the library
        // loaded for the lifetime of all function pointers and handles.
        unsafe {
            let lib = Library::new(LIBRARY)?;
            Ok(Self {
                import_name: *lib.get(b"gss_import_name")?,
                init_sec_context: *lib.get(b"gss_init_sec_context")?,
                delete_sec_context: *lib.get(b"gss_delete_sec_context")?,
                release_name: *lib.get(b"gss_release_name")?,
                release_buffer: *lib.get(b"gss_release_buffer")?,
                _library: lib,
            })
        }
    }
}

pub(super) struct Initiator {
    api: &'static Api,
    target: Handle,
    context: Handle,
}

// SAFETY: system GSSAPI handles are not thread-affine. TDS can move the
// context between workers, but operations require an exclusive borrow.
unsafe impl Send for Initiator {}
// SAFETY: there is no GSS operation or handle access via a shared reference.
unsafe impl Sync for Initiator {}

impl Initiator {
    pub(super) fn new(spn: &str) -> Result<Self, SecurityError> {
        static GSS: OnceLock<Result<Api, libloading::Error>> = OnceLock::new();
        let api = GSS.get_or_init(Api::load).as_ref().map_err(|_| {
            SecurityError::LoadLibraryFailed(format!(
                "Kerberos requer GSSAPI ({LIBRARY}). Confira a instalação e reinicie o DBear."
            ))
        })?;
        let mut ctx = Self {
            api,
            target: ptr::null_mut(),
            context: ptr::null_mut(),
        };
        let mut minor = 0;
        // SAFETY: input bytes and OID remain live during the call. GSS
        // returns an opaque owned name, released once by Drop.
        let major = unsafe {
            (api.import_name)(
                &mut minor,
                &Buffer::input(spn.as_bytes()),
                &Oid::new(KRB5_NT_PRINCIPAL_NAME),
                &mut ctx.target,
            )
        };
        if major != 0 || ctx.target.is_null() {
            return Err(SecurityError::InvalidSpnFormat(format!(
                "Nome de serviço Kerberos inválido ({spn})."
            )));
        }
        Ok(ctx)
    }

    pub(super) fn step(
        &mut self,
        spn: &str,
        challenge: Option<&[u8]>,
    ) -> Result<SspiAuthToken, SecurityError> {
        let input = challenge.map(Buffer::input);
        let mut output = Buffer::default();
        let (mut minor, mut flags) = (0, 0);
        // SAFETY: this initiator owns the handles, and the buffers live
        // until the call returns. Null selects the system credentials and
        // omits optional parameters. Request mutual auth only, never delegation.
        let major = unsafe {
            (self.api.init_sec_context)(
                &mut minor,
                ptr::null_mut(),
                &mut self.context,
                self.target,
                &Oid::new(KRB5),
                GSS_C_MUTUAL_FLAG,
                0,
                ptr::null_mut(),
                input.as_ref().map_or(ptr::null(), ptr::from_ref),
                ptr::null_mut(),
                &mut output,
                &mut flags,
                ptr::null_mut(),
            )
        };
        let mut data = Vec::new();
        if !output.value.is_null() {
            // SAFETY: GSS owns this buffer of output.length bytes through
            // gss_release_buffer. Release it even when the exchange failed.
            unsafe {
                if matches!(major, 0 | GSS_S_CONTINUE_NEEDED) && flags & GSS_C_DELEG_FLAG == 0 {
                    data.extend_from_slice(std::slice::from_raw_parts(output.value, output.length));
                }
                (self.api.release_buffer)(&mut 0, &mut output);
            }
        }
        if !matches!(major, 0 | GSS_S_CONTINUE_NEEDED) {
            return Err(SecurityError::GssapiError {
                major,
                minor,
                message: format!(
                    "Falha Kerberos em {spn}. Confira o ticket com klist, renove com kinit e verifique o SPN e o domínio."
                ),
            });
        }
        if flags & GSS_C_DELEG_FLAG != 0 || (major == 0 && flags & GSS_C_MUTUAL_FLAG == 0) {
            return Err(SecurityError::AuthenticationDenied(
                "Kerberos exige autenticação mútua sem delegação.".into(),
            ));
        }
        if major == GSS_S_CONTINUE_NEEDED && data.is_empty() {
            return Err(SecurityError::InvalidToken);
        }
        Ok(SspiAuthToken::new(data, major == 0))
    }
}

impl Drop for Initiator {
    fn drop(&mut self) {
        // SAFETY: release our handles with the same GSSAPI that made them.
        // Null output discards the optional context deletion token.
        unsafe {
            if !self.context.is_null() {
                (self.api.delete_sec_context)(&mut 0, &mut self.context, ptr::null_mut());
            }
            if !self.target.is_null() {
                (self.api.release_name)(&mut 0, &mut self.target);
            }
        }
    }
}
