# Block Devices

A block device is storage that is read and written in sectors of
`BLOCK_SECTOR_SIZE` (512) bytes: a disk, or a partition of a disk. The code is
in `kernel/src/block` (the device model and partition tables) and
`kernel/src/drivers/ata` (the IDE disk driver).

## The device model

- A driver implements the `BlockDevice` trait: `read` and `write` of one
  sector. The methods take `&self`: a driver serializes its own access to the
  hardware, so callers need no lock. They may block, so call them in thread
  context with interrupts enabled.
- A `Block` is a registered device: a name (`hda`, `hda1`), a type
  (`BlockType`), a size in sectors and its driver. `Block::read` and
  `Block::write` check the sector number and the buffer length before they
  call the driver, and a `Foreign` block can't be written.
- The `BlockManager` (in the system state, behind a sleep `RwLock`) holds
  every registered block. `register_block` adds one, `by_name` finds one.
- Every error is a `BlockError`. It implements `core::error::Error` and
  `Display`, and converts into an `Errno` (`EIO` for device errors and
  timeouts, `EROFS` for a read-only block, and so on).

## Partitions

`partitions::partition_core::scan` reads the MBR of a block and the chain of
extended boot records of each extended partition, and returns the partitions
it found and the problems it skipped (a partition past the end of the disk, a
record without a signature, a chain that loops). Host tests run it on disk
images in memory (`block_from_file`).

`register_partitions` registers each partition that `scan` found as a block
named after the disk and the partition number. The numbers are those of Linux:
1 to 4 are the entries of the MBR, and the partitions in extended partitions
start at 5 (`hda1`, `hda5`, ...). GPTs are not supported. The driver of these
blocks, `Partition`, reads and writes the disk's sectors from the partition's
start.

`mount` can use a disk or a partition that has a
[file system](./file-system.md#file-systems).

## The ATA driver

The driver uses PIO mode with 28-bit LBA, on the two legacy channels: the
primary (ports 0x1F0, IRQ 14) and the secondary (ports 0x170, IRQ 15). Each
channel has two devices: `hda` and `hdb` on the primary, `hdc` and `hdd` on
the secondary. In QEMU, `hda` is `build/disk.img`.

`ide_init` runs as a kernel thread. It resets each channel, checks which
devices are ATA disks (an ATAPI CD-ROM is not, but a disk can be its slave),
sends IDENTIFY DEVICE to each, and registers the disk and its partitions.

A command works like this:

1. The thread locks the channel (a `SleepMutex`) for the whole command.
2. It sets the channel's interrupt state to "expected" and writes the command.
3. It waits on the channel's `WaitQueue` until the interrupt handler marks the
   interrupt as done, with a timeout (`WaitQueue::wait_until_timeout`). Each
   command sets the state again, so a late interrupt of an earlier command
   can't complete a later one.
4. It checks the status register and transfers the data.

Waits for the status register (for example, for BSY to clear) poll it a few
times and then sleep one timer tick at a time until a timeout
(`ata_timer::poll`). Nothing in the driver spins with interrupts masked, and
every wait has a timeout. After a timeout, the driver resets the channel and
sends the command once more. If this fails too, the command fails with
`BlockError::Timeout`.

A disk can acknowledge a write when the data is only in its cache.
`Block::flush` sends FLUSH CACHE, which waits until the data is on the disk. A
file system that writes to its block must call it in `sync`.

## Testing

- `make test` runs the host tests: the partition parser (also with corrupt
  tables), the block checks, the CHS encoding, the IDENTIFY parsing and the
  device detection logic.
- `make KIDNEYOS_TEST=ata smoke-test` boots with a second disk
  (`build/ata-test.img`, made by `build-support/make-ata-test-disk.bash`) as
  the slave of the secondary channel. The IDE driver's thread reads known
  sectors of the disk and of its partition, writes and reads back a sector,
  flushes the cache, makes the disk stop to test the reset, and prints
  `KIDNEYOS_TEST=ata: passed`.
