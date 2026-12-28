//! The two libc functions littlefs calls that littlefs2's `c-stubs` leaves out.
use core::ffi::c_char;

/// How many characters open `text` that are in `set`, or that are not.
///
/// ## Safety
///
/// Both are null terminated.
unsafe fn span(text: *const c_char, set: *const c_char, within: bool) -> usize {
	// SAFETY: neither is read past its null
	let holds = |found: c_char| unsafe {
		let mut index = 0;
		while *set.add(index) != 0 {
			if *set.add(index) == found {
				return true;
			}
			index += 1;
		}
		false
	};
	let mut len = 0;
	// SAFETY: as above
	unsafe {
		while *text.add(len) != 0 && holds(*text.add(len)) == within {
			len += 1;
		}
	}
	len
}

#[unsafe(no_mangle)]
unsafe extern "C" fn strspn(text: *const c_char, set: *const c_char) -> usize {
	// SAFETY: C's own contract
	unsafe { span(text, set, true) }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn strcspn(text: *const c_char, set: *const c_char) -> usize {
	// SAFETY: C's own contract
	unsafe { span(text, set, false) }
}
