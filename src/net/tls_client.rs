//! Pinned-public-key TLS 1.3 client for the Wi-Fi transports (`secure`).
//!
//! [`connect`] wraps an `embedded_io_async` transport (the embassy `TcpSocket`)
//! in an [`embedded_tls`] session trusting the [`PublicKeyPin`] its caller's
//! [`PeerTrust::PinnedKey`] names: the peer's certificate must carry a P-256
//! public key hashing to that pin, and its `CertificateVerify` signature is
//! checked against that key, proving the peer holds the private half. No
//! chains, no CA set, no wall clock, and no check of the cert's other fields:
//! the key is the identity. The firmware holds no public roots, so a
//! [`PeerTrust::PublicRoots`] peer is refused ([`pin_of`]).
//!
//! [`dev_cert_key`] is beet's dev cert key, embedded at build time
//! (`build.rs::embed_dev_cert`), the pin a host serving that cert is reached
//! by. The host re-issues its dev cert (new subject-alt-names) on a LAN move
//! but keeps the key, so the pin survives without a reflash; a genuinely new
//! key (eg its cache wiped) re-pins on the next firmware build via the build
//! script's `rerun-if-changed`.

use crate::utils::random::EspRng;
use beet::prelude::*;
use embedded_tls::Aes128GcmSha256;
use embedded_tls::CertificateEntryRef;
use embedded_tls::CertificateRef;
use embedded_tls::CertificateVerifyRef;
use embedded_tls::CryptoProvider;
use embedded_tls::CryptoRngCore;
use embedded_tls::Sha256;
use embedded_tls::SignatureScheme;
use embedded_tls::TlsConfig;
use embedded_tls::TlsConnection;
use embedded_tls::TlsContext;
use embedded_tls::TlsError;
use embedded_tls::TlsVerifier;
use sha2::Digest as _;

/// The key of beet's dev certificate, the one a host serving it presents:
/// pin a `wss://`/`https://` connection to it with [`PeerTrust::PinnedKey`].
pub fn dev_cert_key() -> PublicKeyPin { PublicKeyPin::of_spki(DEV_CERT_SPKI) }

/// The pin a secure connection is checked against: the one `trust` names, or
/// an error for [`PeerTrust::PublicRoots`], since the firmware holds no roots.
pub(crate) fn pin_of(trust: PeerTrust) -> Result<PublicKeyPin> {
	match trust {
		PeerTrust::PinnedKey(pin) => Ok(pin),
		PeerTrust::PublicRoots => bevybail!(
			"this firmware holds no public roots: pin the peer's key with \
			 `PeerTrust::PinnedKey`, ie `tls_client::dev_cert_key()` for a beet host"
		),
	}
}

/// The dev certificate's DER SubjectPublicKeyInfo, extracted by `build.rs`.
static DEV_CERT_SPKI: &[u8] =
	include_bytes!(concat!(env!("OUT_DIR"), "/dev_cert_spki.der"));

/// The DER a P-256 SubjectPublicKeyInfo opens with, its uncompressed point
/// following: `SEQUENCE`, the `id-ecPublicKey` and `prime256v1` identifiers,
/// then the `BIT STRING` header with no unused bits.
const P256_SPKI_PREFIX: [u8; 26] = [
	0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02,
	0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03,
	0x42, 0x00,
];
/// An uncompressed P-256 point: `0x04` then the 32-byte X and Y.
const P256_POINT_LEN: usize = 65;

/// TLS record read buffer size: must fit the largest encrypted record a peer
/// may send (embedded-tls documents 16640 as the safe value).
const READ_BUF_LEN: usize = 16640;
/// Record write buffer size: outbound records (handshake, ws frames, http
/// requests) are small, and embedded-tls splits larger writes across records.
const WRITE_BUF_LEN: usize = 4096;

/// A freshly allocated TLS record read buffer for [`connect`].
pub(crate) fn read_buf() -> Vec<u8> { alloc::vec![0; READ_BUF_LEN] }
/// A freshly allocated TLS record write buffer for [`connect`].
pub(crate) fn write_buf() -> Vec<u8> { alloc::vec![0; WRITE_BUF_LEN] }

/// Open a TLS 1.3 session over `transport`, trusting a peer holding the key
/// `pin` names. The caller owns the record buffers ([`read_buf`]/[`write_buf`]);
/// they must outlive the returned session.
pub(crate) async fn connect<'buf, S>(
	transport: S,
	pin: PublicKeyPin,
	read_buf: &'buf mut [u8],
	write_buf: &'buf mut [u8],
) -> Result<TlsConnection<'buf, S, Aes128GcmSha256>>
where
	S: embedded_io_async::Read + embedded_io_async::Write + 'buf,
{
	let mut tls = TlsConnection::new(transport, read_buf, write_buf);
	// No server name: a LAN peer is dialled by IP and trust is the pinned key
	// itself, so SNI/hostname checks add nothing.
	let config = TlsConfig::new();
	let mut provider = PinnedProvider {
		rng: EspRng,
		verifier: PinnedVerifier::new(pin),
	};
	tls.open(TlsContext::new(&config, &mut provider))
		.await
		.map_err(|err| bevyhow!("TLS handshake failed: {:?}", err))?;
	Ok(tls)
}

/// The pinned-trust crypto provider: the hardware RNG plus [`PinnedVerifier`].
struct PinnedProvider {
	rng: EspRng,
	verifier: PinnedVerifier,
}

impl CryptoProvider for PinnedProvider {
	type CipherSuite = Aes128GcmSha256;
	type Signature = p256::ecdsa::DerSignature;

	fn rng(&mut self) -> impl CryptoRngCore { &mut self.rng }

	fn verifier(
		&mut self,
	) -> Result<&mut impl TlsVerifier<Self::CipherSuite>, TlsError> {
		Ok(&mut self.verifier)
	}
}

/// Trusts a certificate carrying the pinned public key: the leaf's P-256 key
/// must hash to [`Self::pin`], and the `CertificateVerify` signature must
/// verify against it over the handshake transcript (RFC 8446 §4.4.3), proving
/// the peer holds the private half. Without that signature check a peer could
/// replay the public cert and MITM the session; pinning the key rather than the
/// whole cert lets the host re-issue for new names without breaking the pin.
struct PinnedVerifier {
	/// The key the peer must hold.
	pin: PublicKeyPin,
	/// The presented key once it matched [`Self::pin`], with the transcript
	/// hash at the Certificate message, consumed by
	/// [`TlsVerifier::verify_signature`].
	verified: Option<([u8; P256_POINT_LEN], Sha256)>,
}

impl PinnedVerifier {
	fn new(pin: PublicKeyPin) -> Self {
		Self {
			pin,
			verified: None,
		}
	}
}

impl TlsVerifier<Aes128GcmSha256> for PinnedVerifier {
	fn set_hostname_verification(
		&mut self,
		_hostname: &str,
	) -> Result<(), TlsError> {
		// trust is the pinned public key; hostnames add nothing
		Ok(())
	}

	fn verify_certificate(
		&mut self,
		transcript: &Sha256,
		cert: CertificateRef,
	) -> Result<(), TlsError> {
		let Some(CertificateEntryRef::X509(leaf)) = cert.entries.first() else {
			return Err(TlsError::InvalidCertificate);
		};
		let Some(spki) = p256_spki(*leaf) else {
			error!(
				"the peer's certificate carries no P-256 key, the only kind pinned here"
			);
			return Err(TlsError::InvalidCertificate);
		};
		let presented = PublicKeyPin::of_spki(spki);
		if presented != self.pin {
			error!(
				"the peer presented the key `{}`, not the pinned `{}`",
				presented, self.pin
			);
			return Err(TlsError::InvalidCertificate);
		}
		let mut point = [0; P256_POINT_LEN];
		point.copy_from_slice(&spki[P256_SPKI_PREFIX.len()..]);
		self.verified = Some((point, transcript.clone()));
		Ok(())
	}

	fn verify_signature(
		&mut self,
		verify: CertificateVerifyRef,
	) -> Result<(), TlsError> {
		use p256::ecdsa::signature::Verifier as _;
		let (point, transcript) =
			self.verified.take().ok_or(TlsError::InvalidCertificate)?;
		// a P-256 key signs ECDSA P-256 alone
		if verify.signature_scheme != SignatureScheme::EcdsaSecp256r1Sha256 {
			return Err(TlsError::InvalidSignatureScheme);
		}
		// RFC 8446 §4.4.3: 64 spaces, the context string, a NUL, then the
		// transcript hash up to the Certificate message.
		let mut message = Vec::with_capacity(130);
		message.resize(64, 0x20);
		message.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
		message.extend_from_slice(&transcript.finalize());
		let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(&point)
			.map_err(|_| TlsError::DecodeError)?;
		let signature = p256::ecdsa::Signature::from_der(verify.signature)
			.map_err(|_| TlsError::InvalidSignature)?;
		key.verify(&message, &signature)
			.map_err(|_| TlsError::InvalidSignature)
	}
}

/// The P-256 SubjectPublicKeyInfo in a DER certificate, located by
/// [`P256_SPKI_PREFIX`], which `build.rs` also scans for. Avoids pulling an
/// ASN.1 parser into the firmware: a planted copy elsewhere in the certificate
/// gains nothing, since [`PinnedVerifier::verify_signature`] then demands a
/// signature by that key.
fn p256_spki(der: &[u8]) -> Option<&[u8]> {
	let index = der
		.windows(P256_SPKI_PREFIX.len())
		.position(|window| window == P256_SPKI_PREFIX)?;
	der.get(index..index + P256_SPKI_PREFIX.len() + P256_POINT_LEN)
}
