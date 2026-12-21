//! getrandom `custom` backend for this bare ESP32-S3 target.
//!
//! getrandom 0.3 ships no entropy source for `*-none-elf` targets, so
//! `.cargo/config.toml` selects its `custom` backend
//! (`--cfg getrandom_backend="custom"`) and this module supplies the
//! `__getrandom_v03_custom` symbol getrandom links against, backed by the
//! esp-hal hardware RNG.
//!
//! That is the one piece an app needs to use beet's
//! [`FastRandom`](beet::prelude::FastRandom) and
//! [`SecureRandom`](beet::prelude::SecureRandom) on-device: both seed from
//! `getrandom`, which routes here.
//!
//! With the RF subsystem up (Wi-Fi/BLE enabled) the hardware RNG is a true
//! TRNG; without it the output is only pseudo-random — see the [`esp_hal::rng`]
//! docs for the entropy pre-conditions.

use esp_hal::rng::Rng;

/// getrandom 0.3 `custom` backend hook: fill `len` bytes at `dest` from the
/// esp-hal hardware RNG. Linked in automatically by getrandom; not called
/// directly.
///
/// # Safety
///
/// `dest` must be non-null and valid for writes of `len` bytes. getrandom
/// upholds this contract for every call.
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
	dest: *mut u8,
	len: usize,
) -> Result<(), getrandom::Error> {
	// SAFETY: getrandom guarantees `dest` is valid for `len` writes.
	let buffer = unsafe { core::slice::from_raw_parts_mut(dest, len) };
	Rng::new().read(buffer);
	Ok(())
}

#[cfg(feature = "tls")]
/// The esp-hal hardware RNG as a rand_core 0.6 `CryptoRngCore`.
///
/// `esp_hal::rng::Rng` reads the chip's hardware RNG; with the radio running
/// (always here: `tls` implies `wifi`) it is a true RNG per the ESP32-S3
/// reference manual, justifying the `CryptoRng` marker. What a TLS client's
/// `CryptoProvider` draws from.
#[derive(Default, Clone, Copy)]
pub struct EspRng;

#[cfg(feature = "tls")]
impl rand_core::RngCore for EspRng {
	fn next_u32(&mut self) -> u32 { esp_hal::rng::Rng::new().random() }

	fn next_u64(&mut self) -> u64 {
		let rng = esp_hal::rng::Rng::new();
		((rng.random() as u64) << 32) | rng.random() as u64
	}

	fn fill_bytes(&mut self, dest: &mut [u8]) {
		let rng = esp_hal::rng::Rng::new();
		for chunk in dest.chunks_mut(4) {
			let word = rng.random().to_le_bytes();
			chunk.copy_from_slice(&word[..chunk.len()]);
		}
	}

	fn try_fill_bytes(
		&mut self,
		dest: &mut [u8],
	) -> Result<(), rand_core::Error> {
		self.fill_bytes(dest);
		Ok(())
	}
}
#[cfg(feature = "tls")]
impl rand_core::CryptoRng for EspRng {}

#[cfg(test)]
mod test {
	/// The hardware RNG answers getrandom, so beet's entropy-seeded sources
	/// work on-device.
	#[beet::test]
	fn getrandom_reads_the_hardware_rng() {
		let mut first = [0u8; 16];
		let mut second = [0u8; 16];
		getrandom::fill(&mut first).unwrap();
		getrandom::fill(&mut second).unwrap();
		assert_ne!(first, second);
	}
}
