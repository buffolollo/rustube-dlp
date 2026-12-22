//! Pure-Rust JNI ABI bridge (zero external JNI crate dependencies).
//!
//! Exports:
//! - `JNI_OnLoad`
//! - `Java_com_rustubedlp_RustubeDlp_nativeExecute`
//! - `Java_com_rustubedlp_RustubeDlp_nativeExecuteStreaming`
//! - `Java_com_rustubedlp_RustubeDlp_nativeVersion`
//!
//! All string conversions use UTF-16 (`NewString` / `GetStringChars`) rather
//! than Modified UTF-8 (`NewStringUTF` / `GetStringUTFChars`), so 4-byte UTF-8
//! characters such as emojis work safely on Windows, Linux, and Android ART.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::ffi::{c_char, c_void};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;

use crate::output::OutputEvent;

pub type jint = i32;
pub type jsize = i32;
pub type jchar = u16;
pub type jboolean = u8;
pub type jbyte = i8;
pub type jshort = i16;
pub type jlong = i64;
pub type jfloat = f32;
pub type jdouble = f64;

#[repr(C)]
pub struct _jobject {
    _private: [u8; 0],
}
#[repr(C)]
pub struct _jmethodID {
    _private: [u8; 0],
}
#[repr(C)]
pub struct JavaVM {
    _private: [u8; 0],
}

pub type jobject = *mut _jobject;
pub type jclass = jobject;
pub type jstring = jobject;
pub type jarray = jobject;
pub type jobjectArray = jobject;
pub type jmethodID = *mut _jmethodID;

pub type JNIEnv = *const JNINativeInterface;

#[repr(C)]
#[derive(Copy, Clone)]
pub union jvalue {
    pub z: jboolean,
    pub b: jbyte,
    pub c: jchar,
    pub s: jshort,
    pub i: jint,
    pub j: jlong,
    pub f: jfloat,
    pub d: jdouble,
    pub l: jobject,
}

const JNI_VERSION_1_6: jint = 0x0001_0006;

/// Exact prefix of `struct JNINativeInterface` from JNI 1.6 through slot 228
/// (`ExceptionCheck`), matching NDK r27c `jni.h`.
#[repr(C)]
pub struct JNINativeInterface {
    _pad0: [*const c_void; 6], // slots 0..6
    find_class: unsafe extern "system" fn(env: *mut JNIEnv, name: *const c_char) -> jclass, // slot 6
    _pad1: [*const c_void; 7], // slots 7..14
    throw_new:
        unsafe extern "system" fn(env: *mut JNIEnv, clazz: jclass, message: *const c_char) -> jint, // slot 14
    _pad2: [*const c_void; 2], // slots 15..17
    exception_clear: unsafe extern "system" fn(env: *mut JNIEnv), // slot 17
    _pad3: [*const c_void; 5], // slots 18..23
    delete_local_ref: unsafe extern "system" fn(env: *mut JNIEnv, local_ref: jobject), // slot 23
    _pad4: [*const c_void; 7], // slots 24..31
    get_object_class: unsafe extern "system" fn(env: *mut JNIEnv, obj: jobject) -> jclass, // slot 31
    _pad5: [*const c_void; 1], // slot 32
    get_method_id: unsafe extern "system" fn(
        env: *mut JNIEnv,
        clazz: jclass,
        name: *const c_char,
        sig: *const c_char,
    ) -> jmethodID, // slot 33
    _pad6: [*const c_void; 29], // slots 34..63
    call_void_method_a: unsafe extern "system" fn(
        env: *mut JNIEnv,
        obj: jobject,
        method_id: jmethodID,
        args: *const jvalue,
    ), // slot 63
    _pad7: [*const c_void; 99], // slots 64..163
    new_string:
        unsafe extern "system" fn(env: *mut JNIEnv, unicode_chars: *const jchar, len: jsize) -> jstring, // slot 163
    get_string_length: unsafe extern "system" fn(env: *mut JNIEnv, string: jstring) -> jsize, // slot 164
    get_string_chars: unsafe extern "system" fn(
        env: *mut JNIEnv,
        string: jstring,
        is_copy: *mut jboolean,
    ) -> *const jchar, // slot 165
    release_string_chars:
        unsafe extern "system" fn(env: *mut JNIEnv, string: jstring, chars: *const jchar), // slot 166
    _pad8: [*const c_void; 4], // slots 167..171
    get_array_length: unsafe extern "system" fn(env: *mut JNIEnv, array: jarray) -> jsize, // slot 171
    new_object_array: unsafe extern "system" fn(
        env: *mut JNIEnv,
        length: jsize,
        element_class: jclass,
        initial_element: jobject,
    ) -> jobjectArray, // slot 172
    get_object_array_element:
        unsafe extern "system" fn(env: *mut JNIEnv, array: jobjectArray, index: jsize) -> jobject, // slot 173
    set_object_array_element: unsafe extern "system" fn(
        env: *mut JNIEnv,
        array: jobjectArray,
        index: jsize,
        value: jobject,
    ), // slot 174
    _pad9: [*const c_void; 53], // slots 175..228
    exception_check: unsafe extern "system" fn(env: *mut JNIEnv) -> jboolean, // slot 228
}

#[inline]
unsafe fn vtable<'a>(env: *mut JNIEnv) -> &'a JNINativeInterface {
    unsafe { &**env }
}

#[inline]
unsafe fn exception_pending(env: *mut JNIEnv) -> bool {
    unsafe { (vtable(env).exception_check)(env) != 0 }
}

unsafe fn throw_java_exception(env: *mut JNIEnv, class_name: &str, msg: &str) {
    unsafe {
        let vt = vtable(env);
        if (vt.exception_check)(env) != 0 {
            return;
        }
        let mut cls_c = class_name.as_bytes().to_vec();
        cls_c.push(0);
        let cls = (vt.find_class)(env, cls_c.as_ptr() as *const c_char);
        if cls.is_null() {
            return;
        }
        let mut msg_c = msg.as_bytes().to_vec();
        msg_c.push(0);
        let _ = (vt.throw_new)(env, cls, msg_c.as_ptr() as *const c_char);
        (vt.delete_local_ref)(env, cls);
    }
}

unsafe fn jstring_to_rust(env: *mut JNIEnv, jstr: jstring) -> Option<String> {
    if jstr.is_null() {
        return None;
    }
    unsafe {
        let vt = vtable(env);
        let len = (vt.get_string_length)(env, jstr);
        if len <= 0 {
            return Some(String::new());
        }
        let chars = (vt.get_string_chars)(env, jstr, ptr::null_mut());
        if chars.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(chars, len as usize);
        let s = String::from_utf16_lossy(slice);
        (vt.release_string_chars)(env, jstr, chars);
        Some(s)
    }
}

unsafe fn rust_to_jstring(env: *mut JNIEnv, s: &str) -> jstring {
    unsafe {
        let vt = vtable(env);
        let utf16: Vec<u16> = s.encode_utf16().collect();
        let dummy: u16 = 0;
        let ptr = if utf16.is_empty() {
            &dummy as *const u16
        } else {
            utf16.as_ptr()
        };
        (vt.new_string)(env, ptr, utf16.len() as jsize)
    }
}

unsafe fn read_args_array(env: *mut JNIEnv, args: jobjectArray) -> Result<Vec<String>, ()> {
    if args.is_null() {
        return Ok(Vec::new());
    }
    unsafe {
        let vt = vtable(env);
        let len = (vt.get_array_length)(env, args);
        if exception_pending(env) {
            return Err(());
        }
        if len <= 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(len as usize);
        for i in 0..len {
            let elem = (vt.get_object_array_element)(env, args, i);
            if exception_pending(env) {
                return Err(());
            }
            if elem.is_null() {
                throw_java_exception(
                    env,
                    "java/lang/IllegalArgumentException",
                    "argument array contains null element",
                );
                return Err(());
            }
            let s = jstring_to_rust(env, elem);
            (vt.delete_local_ref)(env, elem);
            match s {
                Some(v) => out.push(v),
                None => {
                    if !exception_pending(env) {
                        throw_java_exception(
                            env,
                            "java/lang/OutOfMemoryError",
                            "failed to read Java string argument",
                        );
                    }
                    return Err(());
                }
            }
        }
        Ok(out)
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn JNI_OnLoad(_vm: *mut JavaVM, _reserved: *mut c_void) -> jint {
    JNI_VERSION_1_6
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rustubedlp_RustubeDlp_nativeExecute(
    env: *mut JNIEnv,
    _class: jclass,
    args: jobjectArray,
) -> jobjectArray {
    if env.is_null() {
        return ptr::null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        let rust_args = match read_args_array(env, args) {
            Ok(a) => a,
            Err(()) => return ptr::null_mut(),
        };
        let res = crate::execute_args(&rust_args);

        let vt = vtable(env);
        let str_class = (vt.find_class)(env, c"java/lang/String".as_ptr());
        if str_class.is_null() {
            return ptr::null_mut();
        }
        let arr = (vt.new_object_array)(env, 3, str_class, ptr::null_mut());
        (vt.delete_local_ref)(env, str_class);
        if arr.is_null() || exception_pending(env) {
            return ptr::null_mut();
        }

        let exit_str = res.exit_code.to_string();
        let values = [exit_str.as_str(), res.stdout.as_str(), res.stderr.as_str()];
        for (i, val) in values.iter().enumerate() {
            let jstr = rust_to_jstring(env, val);
            if jstr.is_null() || exception_pending(env) {
                (vt.delete_local_ref)(env, arr);
                return ptr::null_mut();
            }
            (vt.set_object_array_element)(env, arr, i as jsize, jstr);
            (vt.delete_local_ref)(env, jstr);
            if exception_pending(env) {
                (vt.delete_local_ref)(env, arr);
                return ptr::null_mut();
            }
        }
        arr
    }));
    match result {
        Ok(arr) => arr,
        Err(_) => {
            unsafe {
                throw_java_exception(
                    env,
                    "java/lang/RuntimeException",
                    "internal Rust panic in nativeExecute",
                );
            }
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rustubedlp_RustubeDlp_nativeExecuteStreaming(
    env: *mut JNIEnv,
    _class: jclass,
    args: jobjectArray,
    listener: jobject,
) -> jint {
    if env.is_null() {
        return 1;
    }
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        let rust_args = match read_args_array(env, args) {
            Ok(a) => a,
            Err(()) => return 1,
        };
        if listener.is_null() {
            return crate::execute_args(&rust_args).exit_code;
        }
        let vt = vtable(env);
        let listener_cls = (vt.get_object_class)(env, listener);
        if listener_cls.is_null() || exception_pending(env) {
            return 1;
        }
        let on_stdout = (vt.get_method_id)(
            env,
            listener_cls,
            c"onStdout".as_ptr(),
            c"(Ljava/lang/String;)V".as_ptr(),
        );
        if on_stdout.is_null() || exception_pending(env) {
            (vt.delete_local_ref)(env, listener_cls);
            return 1;
        }
        let on_stderr = (vt.get_method_id)(
            env,
            listener_cls,
            c"onStderr".as_ptr(),
            c"(Ljava/lang/String;)V".as_ptr(),
        );
        (vt.delete_local_ref)(env, listener_cls);
        if on_stderr.is_null() || exception_pending(env) {
            return 1;
        }

        crate::execute_args_streaming(&rust_args, |ev| {
            let (mid, text) = match &ev {
                OutputEvent::Stdout(s) => (on_stdout, s.as_str()),
                OutputEvent::Stderr(s) => (on_stderr, s.as_str()),
            };
            let jstr = rust_to_jstring(env, text);
            if jstr.is_null() || exception_pending(env) {
                return false;
            }
            let arg = jvalue { l: jstr };
            (vt.call_void_method_a)(env, listener, mid, &arg);
            (vt.delete_local_ref)(env, jstr);
            !exception_pending(env)
        })
    }));
    match result {
        Ok(code) => code,
        Err(_) => {
            unsafe {
                throw_java_exception(
                    env,
                    "java/lang/RuntimeException",
                    "internal Rust panic in nativeExecuteStreaming",
                );
            }
            1
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rustubedlp_RustubeDlp_nativeVersion(
    env: *mut JNIEnv,
    _class: jclass,
) -> jstring {
    if env.is_null() {
        return ptr::null_mut();
    }
    let result = catch_unwind(AssertUnwindSafe(|| unsafe {
        rust_to_jstring(env, crate::version())
    }));
    match result {
        Ok(s) => s,
        Err(_) => {
            unsafe {
                throw_java_exception(
                    env,
                    "java/lang/RuntimeException",
                    "internal Rust panic in nativeVersion",
                );
            }
            ptr::null_mut()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    fn slot<F>(offset: usize) -> usize {
        assert_eq!(offset % size_of::<*const c_void>(), 0);
        offset / size_of::<*const c_void>()
    }

    #[test]
    fn jni_vtable_slot_offsets_match_spec() {
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, find_class)), 6);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, throw_new)), 14);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, exception_clear)), 17);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, delete_local_ref)), 23);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, get_object_class)), 31);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, get_method_id)), 33);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, call_void_method_a)), 63);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, new_string)), 163);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, get_string_length)), 164);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, get_string_chars)), 165);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, release_string_chars)), 166);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, get_array_length)), 171);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, new_object_array)), 172);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, get_object_array_element)), 173);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, set_object_array_element)), 174);
        assert_eq!(slot::<()>(offset_of!(JNINativeInterface, exception_check)), 228);
    }
}
