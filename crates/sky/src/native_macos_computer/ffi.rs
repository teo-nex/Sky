// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::ffi::c_void;

pub type CFTypeRef = *const c_void;
pub type CFAllocatorRef = *const c_void;
pub type CFIndex = isize;
pub type CFTypeID = usize;
pub type CFBooleanRef = CFTypeRef;
pub type CFStringRef = CFTypeRef;
pub type CFArrayRef = CFTypeRef;
pub type AXUIElementRef = CFTypeRef;
pub type AXValueRef = CFTypeRef;
pub type AXError = i32;
pub type pid_t = i32;
pub type UInt8 = u8;
pub type Boolean = u8;
pub type CFStringEncoding = u32;

pub const CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;

pub const AX_VALUE_CGPOINT_TYPE: i32 = 1;
pub const AX_VALUE_CGSIZE_TYPE: i32 = 2;

pub const K_AX_ERROR_SUCCESS: AXError = 0;
pub const K_AX_ERROR_ATTRIBUTE_UNSUPPORTED: AXError = -25205;
pub const K_AX_ERROR_ACTION_UNSUPPORTED: AXError = -25206;
pub const K_AX_ERROR_APIDISABLED: AXError = -25211;
pub const K_AX_ERROR_NOVALUE: AXError = -25212;
pub const K_AX_ERROR_INVALIDUIELEMENT: AXError = -25202;

pub const PROC_PIDTBSDINFO: i32 = 3;
pub const PROC_PIDPATHINFO_MAXSIZE: u32 = 4096;
pub const PROC_BSDINFO_SIZE: i32 = 136;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CFRange {
    pub location: CFIndex,
    pub length: CFIndex,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
pub struct ProcBsdInfo {
    pub pbi_flags: u32,
    pub pbi_status: u32,
    pub pbi_xstatus: u32,
    pub pbi_pid: u32,
    pub pbi_ppid: u32,
    pub pbi_uid: u32,
    pub pbi_gid: u32,
    pub pbi_ruid: u32,
    pub pbi_rgid: u32,
    pub pbi_svuid: u32,
    pub pbi_svgid: u32,
    pub rfu_1: u32,
    pub pbi_comm: [u8; 16],
    pub pbi_name: [u8; 32],
    pub pbi_nfiles: u32,
    pub pbi_pgid: u32,
    pub pbi_pjobc: u32,
    pub e_tdev: u32,
    pub e_tpgid: u32,
    pub pbi_nice: i32,
    pub pbi_start_tvsec: u64,
    pub pbi_start_tvusec: u64,
}

const _: () = {
    assert!(std::mem::size_of::<ProcBsdInfo>() == 136);
    assert!(std::mem::align_of::<ProcBsdInfo>() == 8);
    assert!(std::mem::size_of::<CFRange>() == 16);
    assert!(std::mem::size_of::<CGPoint>() == 16);
    assert!(std::mem::size_of::<CGSize>() == 16);
};

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> Boolean;

    pub fn CFArrayGetTypeID() -> CFTypeID;
    pub fn CFArrayGetCount(a: CFArrayRef) -> CFIndex;
    pub fn CFArrayGetValueAtIndex(a: CFArrayRef, idx: CFIndex) -> *const c_void;

    pub fn CFStringGetTypeID() -> CFTypeID;
    pub fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    pub fn CFStringGetBytes(
        s: CFStringRef,
        r: CFRange,
        enc: CFStringEncoding,
        loss: UInt8,
        ext: Boolean,
        buf: *mut UInt8,
        max: CFIndex,
        used: *mut CFIndex,
    ) -> CFIndex;
    pub fn CFStringCreateWithBytes(
        alloc: CFAllocatorRef,
        bytes: *const UInt8,
        n: CFIndex,
        enc: CFStringEncoding,
        ext: Boolean,
    ) -> CFStringRef;

    pub fn CFBooleanGetTypeID() -> CFTypeID;
    pub fn CFBooleanGetValue(b: CFBooleanRef) -> Boolean;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub fn AXIsProcessTrusted() -> Boolean;
    pub fn AXUIElementGetTypeID() -> CFTypeID;
    pub fn AXUIElementCreateApplication(pid: pid_t) -> AXUIElementRef;
    pub fn AXUIElementGetPid(el: AXUIElementRef, pid: *mut pid_t) -> AXError;
    pub fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, secs: f32) -> AXError;
    pub fn AXUIElementCopyAttributeValue(
        el: AXUIElementRef,
        attr: CFStringRef,
        out: *mut CFTypeRef,
    ) -> AXError;
    pub fn AXUIElementGetAttributeValueCount(
        el: AXUIElementRef,
        attr: CFStringRef,
        cnt: *mut CFIndex,
    ) -> AXError;
    pub fn AXUIElementCopyAttributeValues(
        el: AXUIElementRef,
        attr: CFStringRef,
        idx: CFIndex,
        max: CFIndex,
        out: *mut CFArrayRef,
    ) -> AXError;
    pub fn AXUIElementIsAttributeSettable(
        el: AXUIElementRef,
        attr: CFStringRef,
        settable: *mut Boolean,
    ) -> AXError;
    pub fn AXUIElementCopyActionNames(el: AXUIElementRef, out: *mut CFArrayRef) -> AXError;
    pub fn AXUIElementPerformAction(el: AXUIElementRef, action: CFStringRef) -> AXError;
    pub fn AXUIElementSetAttributeValue(
        el: AXUIElementRef,
        attr: CFStringRef,
        val: CFTypeRef,
    ) -> AXError;

    pub fn AXValueGetTypeID() -> CFTypeID;
    pub fn AXValueGetType(v: AXValueRef) -> i32;
    pub fn AXValueGetValue(v: AXValueRef, t: i32, ptr: *mut c_void) -> Boolean;
}

unsafe extern "C" {
    pub fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buf: *mut c_void, bufsize: i32) -> i32;
    pub fn proc_pidpath(pid: i32, buf: *mut c_void, bufsize: u32) -> i32;
    pub fn getuid() -> u32;
}
