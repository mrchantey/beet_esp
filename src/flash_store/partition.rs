//! [`PartitionTable`], a board's flash layout read as the firmware compiles.

/// A `partitions.csv`, so a size is declared there and nowhere else.
pub struct PartitionTable(&'static [u8]);

impl PartitionTable {
	/// The table `csv` is the text of.
	pub const fn new(csv: &'static [u8]) -> Self { Self(csv) }

	/// The length in bytes of the partition named `label`.
	///
	/// ## Panics
	///
	/// Panics, failing the build where it is const, when the table names no
	/// such partition or its size is not hexadecimal.
	pub const fn len_of(&self, label: &str) -> usize {
		let mut line = 0;
		while line < self.0.len() {
			if self.names(line, label.as_bytes()) {
				return self.hex(self.column(line, 4));
			}
			while line < self.0.len() && self.0[line] != b'\n' {
				line += 1;
			}
			line += 1;
		}
		panic!("the board's `partitions.csv` names no such partition")
	}

	/// Whether the line at `start` is the partition `label`'s.
	const fn names(&self, start: usize, label: &[u8]) -> bool {
		let mut index = 0;
		while index < label.len() {
			if start + index >= self.0.len()
				|| self.0[start + index] != label[index]
			{
				return false;
			}
			index += 1;
		}
		start + index < self.0.len() && self.0[start + index] == b','
	}

	/// Where column `count` of the line at `index` starts, its spaces passed.
	const fn column(&self, mut index: usize, count: usize) -> usize {
		let mut found = 0;
		while found < count {
			assert!(
				index < self.0.len() && self.0[index] != b'\n',
				"a partition has five columns"
			);
			if self.0[index] == b',' {
				found += 1;
			}
			index += 1;
		}
		while index < self.0.len() && self.0[index] == b' ' {
			index += 1;
		}
		index
	}

	/// The `0x` number at `index`.
	const fn hex(&self, index: usize) -> usize {
		assert!(
			index + 2 < self.0.len()
				&& self.0[index] == b'0'
				&& self.0[index + 1] == b'x',
			"a partition's size is written in hexadecimal"
		);
		let mut value = 0;
		let mut index = index + 2;
		while index < self.0.len() && self.0[index].is_ascii_hexdigit() {
			let digit = match self.0[index] {
				digit @ b'0'..=b'9' => digit - b'0',
				digit => (digit | 0x20) - b'a' + 10,
			};
			value = value * 16 + digit as usize;
			index += 1;
		}
		value
	}
}

#[cfg(test)]
mod test {
	use super::*;
	use beet::prelude::*;

	#[beet::test]
	fn reads_each_board() {
		let devkit = PartitionTable::new(include_bytes!(
			"../../boards/esp32-s3-devkit/partitions.csv"
		));
		devkit.len_of("store").xpect_eq(0x10_0000);
		devkit.len_of("secrets").xpect_eq(0x1_0000);
		let stick = PartitionTable::new(include_bytes!(
			"../../boards/m5-stick-s3/partitions.csv"
		));
		stick.len_of("store").xpect_eq(0x3_0000);
		stick.len_of("secrets").xpect_eq(0x1_0000);
	}
}
