// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::cell::{Cell, RefCell};
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_ui_kit::{UIDocumentPickerDelegate, UIDocumentPickerViewController};
use objc2_uniform_type_identifiers::{UTType, UTTypeFolder, UTTypeItem};

thread_local! {
    // The picker holds its delegate weakly.
    static DELEGATE: RefCell<Option<Retained<Delegate>>> = const { RefCell::new(None) };
    static PICKED: Cell<fn(&NSURL)> = const { Cell::new(file) };
}

fn file(url: &NSURL) {
    if let Some(path) = url.path() {
        livi_ui::file_picked(&PathBuf::from(path.to_string()));
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LiviPickerDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UIDocumentPickerDelegate for Delegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn picked(&self, _picker: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
            if let Some(url) = urls.firstObject() {
                PICKED.get()(&url);
            }
        }
    }
);

fn delegate(mtm: MainThreadMarker) -> Retained<Delegate> {
    DELEGATE.with_borrow_mut(|d| {
        d.get_or_insert_with(|| {
            // SAFETY: init is NSObject's designated initializer, Delegate adds no state.
            unsafe { msg_send![Delegate::alloc(mtm), init] }
        })
        .clone()
    })
}

pub fn pick() {
    // SAFETY: UTTypeItem is an immutable framework constant.
    present(unsafe { UTTypeItem }, true, None, file);
}

pub fn pick_folder() -> bool {
    let start = crate::storage::drives().into_iter().next().map(|drive| {
        let path = NSString::from_str(&drive.path.to_string_lossy());
        NSURL::fileURLWithPath_isDirectory(&path, true)
    });
    // SAFETY: UTTypeFolder is an immutable framework constant.
    let folder = unsafe { UTTypeFolder };
    present(folder, false, start.as_deref(), crate::storage::keep)
}

fn present(kind: &UTType, copy: bool, start: Option<&NSURL>, picked: fn(&NSURL)) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(root) = crate::scene::window(mtm).and_then(|w| w.rootViewController()) else {
        eprintln!("[ios] no view controller to show the document picker on");
        return false;
    };
    if root.presentedViewController().is_some() {
        return false;
    }
    PICKED.set(picked);
    let types = NSArray::from_slice(&[kind]);
    let picker = UIDocumentPickerViewController::initForOpeningContentTypes_asCopy(
        UIDocumentPickerViewController::alloc(mtm),
        &types,
        copy,
    );
    let delegate = delegate(mtm);
    picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    if start.is_some() {
        picker.setDirectoryURL(start);
    }
    root.presentViewController_animated_completion(&picker, true, None);
    true
}
