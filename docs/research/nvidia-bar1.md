# Large BAR1 on the GTX 1080 Ti: closed-driver study (started 2026-12-05)

Goal: the proprietary 580.196.07 driver using a BAR1 larger than 256 MB on GP102, so Vulkan exposes more (ideally
all) VRAM as host-visible. NvStrapsReBar's author reports the Linux driver "does not crash, but does not pick up the
new BAR size" on Pascal.

## What is known

- **Strap side** (`tools-src/nvstrapsrebar/ReBarDxe/SetupNvStraps.c`, envytools pstraps): BAR1 size lives in
  `0x101000` bits 14-15 (part 1) and `0x10100c` bits 20-22 (part 2); writing with bit 31 set overrides the strap.
  Pascal gets a fixed (not resizable) larger BAR this way.
- **Driver side** (nvdriver's study of 580.178.04 on GV100, `refs/nvdriver__nvdriver/analysis/closed-driver-580/`):
  - RM keeps BAR sizes at `KernelBus+0x550 + 8n` (count `+0x50c`), filled in KernelBus PreInitLocked
    (`_nv039599rm` in 580.178.04), which reads `0x8860c`, `0x88610`, `0x1708`, `0x10100c`. Its body was not read.
  - The size **does not come from the OS PCI resource**: on their fixture RM reported 32 GiB with a 16 GiB resource.
  - `apertureLength` = that size, shrinkable only by `RMBar1ApertureSizeMB`; `kbusInitBar1` asserts
    `apertureLength <= PCI BAR1 size`. 32 GiB BAR1 works on V100 with the same monolithic (non-GSP) RM.
- **Public source** `refs/NVIDIA__open-gpu-kernel-modules` at tag 580.196.07 has `kern_bus.c`, Pascal/Maxwell HALs
  (`kern_bus_gp100.c`, `kern_bus_gm107.c`); the physical-side BAR-size code is not in it.
- **Our blob**: `nv-kernel.o_binary` 580.196.07 (112 MB, symbols obfuscated `_nvNNNNNNrm`, ~59.5k functions).
  `kbusInitBar1_GM107` = `_nv039468rm` here (= `_nv039462rm` in 580.178.04: numbering shifted ~+6 in this area).

## Found (2026-12-05, Hex-Rays on dfo1 + objdump with relocations; 580.196.07 numbering)

The BAR sizes come from a chain of small HAL functions, not from Linux's PCI resource:

| Function | What it is | Evidence |
|---|---|---|
| `_nv039605rm` | KernelBus PreInitLocked: HAL `+0x100` (init sizes), `_nv039382rm`, `_nv039381rm`, `_nv039340rm` | [D] |
| `_nv039381rm` | `kbusDetermineBar1ApertureLength`: `apertureLength = KernelBus+0x558` (PCI BAR1 size), shrink-only `RMBar1ApertureSizeMB` | [D]+[S] |
| `_nv039473rm` | `kbusInitBarsSize_KERNEL`: control `0x20801803` to physical RM | [A] |
| `_nv057440rm` | handler of `0x20801803` (table `.rodata+0x4dab6c0`): copies count/sizes/bases from `GPU+0x1f88` (+0x50c/+0x550/+0x510) | [D] |
| `_nv018536rm`, `_nv018537rm` | fill sizes once: `[0] = hal+680()`, **`[1] = hal+688(gpu) << 20`**, `[2] = hal+696(gpu) << 20` (`_nv018536rm` can also take them from a table via `_nv031156rm`) | [D] |
| `_nv018480rm` | BIF HAL `+0x2b0` (= +688), **BAR1 size in MB**: if config `0x60c` bit 11 and `0x610` bit 11: `64 << ((cfg[0x610] >> 7) & 0xf)`; else `64 << gpuHal[+0x8c0](gpu)` | [A] |
| `_nv018486rm` | `+0x2b8` (BAR2): `0x10100c` bit 23 ? 16 : 32 MB | [A] |
| `_nv031084rm` | GPU HAL `+0x8c0` for old chips (default branch of `_nv005983rm`): `reg 0x1708 & 0xf` | [A]; nvdriver saw GV100 read 0x1708 |
| `_nv031085rm` | same slot for Turing+ (mask `0x09f8ffe0`): config `0x88bc0` bits 8-12 minus 6 (ReBAR control) | [A] |
| `_nv031082rm` | same slot for GA100/GH100/GB10x (mask `0xc06`): `return 2` (256 MB) | [A] |

Live values on the 1080 Ti (sysfs config): extended capability `0x600` is NVIDIA's vendor-specific one;
`0x60c = 0x1801` (bit 11 set), `0x610 = 0x1001` (bit 11 clear) → RM takes the fallback, `64 MB << (0x1708 & 0xf)`.
BAR0 MMIO (`0x1708`, straps) could not be read: `IO_STRICT_DEVMEM` refuses mapping a BAR a driver owns.
The encoding is the same as NvStrapsReBar's (size = 64 MB << n; stock n = 2).

## What that means

Two things must both hold for a larger BAR1:
1. **Hardware**: the card decodes a larger BAR1 (strap override `0x101000` bits 14-15, `0x10100c` bits 20-22, bit 31,
   before PCI enumeration; GP102 silicon does this, the Tesla P40 ships with a 32 GiB BAR1).
2. **RM** computes the same size. Ways, cheapest first:
   - `0x1708` already follows the strap override (then NvStrapsReBar's "not picked up" has another cause: check by
     reading `0x1708` after an override, with the driver unbound);
   - NVIDIA's VSEC: set `0x610` bit 11 and bits 7-10 = n (if writable) → RM's first path;
   - binary patch of `_nv031084rm` (or `_nv018480rm`) in `nv-kernel.o_binary`, then DKMS rebuild. Must never claim
     more than the hardware BAR, or mappings past it hang the GPU.

## Hypotheses to test (decompile `_nv0396xx` PreInitLocked + helpers)

1. RM derives BAR1 size from the strap fields but a Pascal HAL caps or ignores part 2 (`0x10100c` bits 20-22).
2. RM reads a config-mirror value (`0x8860c`/`0x88610`) that the strap override does not change.
3. Something else (VBIOS table, `0x1708`) fixes 256 MB on GeForce Pascal.

If RM can be made to use the larger size, the blob is a relocatable object linked by DKMS on this machine, so a
binary patch of `nv-kernel.o_binary` + DKMS rebuild is possible. The 1080 Ti is headless, so its strap writes could
also be done from Linux (unbind, write via BAR0 `resource0` mmap, PCI remove + rescan) instead of a BIOS mod.

## Analysis setup

`RE_BIN=work/nvrm/nv-kernel-580.196.07.o tools/linux/re.sh {status,start,decomp EA,pull}`; dfo1 dir
`/home/carl/ida-share/larp/24c741bc9b37`, Ghidra program in `/projects/larp`. Local disassembly
`work/nvrm/rm.disr` (objdump with relocations).

## Result (2026-12-05): not possible on GP102 from software

Tested on makwa's 1080 Ti with no driver bound, by writing one dword at a time into BAR1 and checking AER for Unsupported Request (UR):

- **Strap override** (`0x10100c` part2=6, bit 31) and a root-port remove/rescan make the card *advertise* a 16 GiB BAR1. Linux assigns it, but the GPU accepts writes only below 256 MiB; everything above gets a UR.
- **NVIDIA VSEC `0x610`:** with bit 11 set, the advertised BAR1 size is `4 GiB << ((0x610 >> 7) & 0xf)` (0x1801 = 4 GiB, 0x1901 = 16 GiB, 0x1c01 = 1 TiB). Without bit 11, the strap decides. Note that RM's own formula (`64 MiB << n`) differs.
  - At 0x1901 the decode is still 256 MiB.
  - At 0x1801 it is smaller still.
- **`0x1708` stays 2** (64 MiB << 2 = 256 MiB) in every configuration, and writes to it are ignored. It is the real decode size, latched at reset (VBIOS devinit or a priv-protected path; Pascal VBIOS is signed).
- **Making RM use a larger size**, via the VSEC path or a patch of the BAR1-size HAL (`_nv031084rm`) to use the OS BAR length, makes RM write a structure about 2 MiB below the BAR1 end. That write gets a UR, then RM dereferences NULL in `_nv027716rm` and the kernel hangs. Two host crashes, 18:55 and 19:09.
- **Agrees with the NvStrapsReBar README:** Pascal "can enable a large BAR on the PCI bus" but the Windows driver crashes and the Linux driver ignores it.

Conclusion: the 1080 Ti keeps a 256 MiB BAR1. The hardware decode, not the driver, is the limit. The driver patch was reverted.

## Lead: the VBIOS init-from-ROM (IFR) strap ops (2026-12-05)

- **A secondary bus reset clears the strap override:** after it, `0x10100c` is back to `0x2013000` and the BAR is back to 256 MiB. The override can't be carried through a reset from the host.
- **RM never writes `0x1708`.** The only matches are register-allowlist checks (`_nv031250rm`, `_nv031251rm`), debug prints, and a strided table in another unit.
- **Tesla P40 (also GP102) reports a 32 GiB BAR1** under the same driver. The chip and RM support large BAR1, so the 1080 Ti's 256 MiB is board configuration.
- **The 1080 Ti flash** (VBIOS 86.02.39.00.90, PG611 SKU 50) is 512 KiB. Read it through the BAR0 PROM window at 0x300000 (clear `0x88050` bit 0). The IFR (`NVGI`) is at flash offset 0, size 0xa00, data size 0x888; the PCI image starts at 0xa00. The backup is in `work/vbios/` with SHA256SUMS.
- **The IFR script starts with RMW ops on the strap registers:** `0x82101002` (0x101000) and `0x8210100e` (0x10100c), each with mask `ffffffff` and value 0, so they're no-op placeholders. Setting `0x10100c` there (mask `ff8fffff`, value `0x80600000` for 16 GiB) would apply the strap during reset, before the decode size is latched. That is untested.
- **IFR header word 3** (`0x65983842`) isn't a CRC32, dword sum or byte sum of the obvious ranges. It may be a hash or signature.
- **Next:** compare against a Tesla P40 VBIOS IFR (TechPowerUp 231406, 86.02.23.00.01) to see how NVIDIA sets a large BAR1 on GP102.

## P40 comparison (2026-12-05)

The P40 VBIOS used is TechPowerUp 231406, 86.02.23.00.01, PG610 SKU 200, sha1 9909be84…. It is a full flash image beginning with `NVGI`.

- **IFR header word 3 is the PCI subsystem ID, not a checksum:** P40 `0x11d910de`; 1080 Ti `0x65983842` = EVGA 3842:6598.
- **Same 0x888-byte IFR in both.** Only 19 dwords differ:
  - **`0x10100c` strap op:** P40 mask `0x7ffeffff`, value `0x80000000` (override bit 31 on, bit 16 cleared, size bits from board straps); 1080 Ti is a no-op.
  - **Other register writes:** `0x10ebb8` (P40 0x10000), `0x13717c`, and config mirrors `0x88050` (2), `0x880f0`, `0x88084`, `0x88708`, plus `0x8c380` (P40 0x80000009).
  - **Layout pointers:** `0x112b0`/`0x15f18`.
  - **Falcon IMEM bytes:** two words at +0x4ec are the same bytes reordered (build variance).
- **No integrity field found in the IFR.** Whether the PMU's signed devinit verifies the IFR region is unknown.
- **Prepared, not flashed:** `work/vbios/gp102-flash-bar1-16g.bin` = backup with the `0x10100c` op set to mask `0x7f8fffff`, value `0x80600000` (override + part2=6 = 16 GiB). It differs in 4 bytes.
- **Flashing needs** nvflash (it may refuse a modified Pascal image) or an external SPI programmer (CH341A + SOIC-8 clip). The programmer is also the recovery path.

## nvflash certificate check is software-side and patchable on Pascal (2026-12-05)

Decompiled nvflash64.exe 5.370 (RE id 25518098c3bc; binary at work/nvflash/dl/). The BIOS-cert gate is entirely in nvflash software for the legacy (pre-Cert-2.0) path, which is what Pascal uses:

- **`sub_1400DE610`** is the verification orchestrator. It calls **`sub_1401D36F0`** (the legacy cert verifier) and gates on the integer status:
  - `== 8` → "BCRT Error: Certificate verification failed" → abort (return -1).
  - `== 1` → "BCRT Error: VBIOS uncertified" / "Provide an Enthusiast Key" → abort (return -1).
  - any other value → falls through to `return 0` = **success, write proceeds**.
- **`sub_1401D36F0`** returns 1, 8, or its computed `v57`. On a bad cert it ends at `return 8`.
- **Cert 2.0 is verified "by PMU"** (line 760: "BCRT: Start Certificate 2.0 verification by PMU") — i.e. in GPU silicon. That is why Turing+ cannot be bypassed by patching nvflash, but **Pascal (software path) can.** Matches the field reports (modified Pascal BIOSes boot when flashed by a programmer; nvflash refuses them only in software).
- **The patch:** neuter the orchestrator's two abort comparisons (`==8`, `==1`) so neither is ever taken — the verifier still runs, only its abort decision is ignored. Equivalently, force `sub_1401D36F0` to return a value ∉ {1,8}.
- **Does the cert even cover our edit?** Our 4 bytes are at flash 0x28, inside the IFR/NVGI block (0x0), before the first PCI image (0xa00). The x509 certs are at 0x1092f+. Whether the signed hash range includes the IFR is unresolved; the patch makes it moot.

### To actually build it
- The binary we would run is the **Linux `nvflash-linux-x64`, version 5.867.0** (work/nvflash/dl/) — newer than the 5.370 decomp. Same cert strings and logic.
- In 5.867 the cert strings are reached via a pointer table, so objdump string-xref can't locate the gate. Needs a proper decomp/xref pass on the 5.867 Linux binary (IDA on dfo1) to get exact byte offsets.

### Recovery caveat (unchanged by this)
Flashing itself is safe: the card runs at its current 256 MiB BAR during the flash; the IFR change only takes effect at the next cold boot. The risk is that cold boot — a 16 GiB BAR could hang POST or the driver (as the live 16 GiB attempts did). Recovery from a POST hang still needs a hardware programmer. So the nvflash patch removes the programmer requirement for *flashing*, not necessarily for *recovery*.

## Patched nvflash built (2026-12-05)

Decompiled the Linux `nvflash-linux-x64` 5.867.0 on dfo1 (RE id 754693fb8f83, IDA+Hex-Rays). The cert gate is `sub_5559FA` (0x5559fa); legacy verifier is `sub_7D7A7C` (0x7d7a7c). Two code paths, both now neutered:

- **Legacy path** (image type ∉ {15..27}, reached via `jne 555d78`): `v42 = sub_7D7A7C(...)`; `if (v42==8) abort; else if (v42!=1) return 0 /*write*/; else abort`.
  - `0x1561e7` `74 1e` (je, ==8 abort) → `90 90`
  - `0x1561ec` `74 7a` (je, ==1 abort) → `90 90`
- **Early path** (image type ∈ {15..27}): `if (v14==0xFFFFFFFF) abort /*uncertified*/; else if (verify(...)==1) abort /*cert error*/; else -> Cert 2.0 PMU path`.
  - `0x155b7b` `0f84 31020000` (je uncertified) → `90`×6
  - `0x155b93` `0f84 67020000` (je cert error) → `90`×6
- **Cert 2.0 "by PMU" path left untouched** — GPU-enforced, does not apply to Pascal. If a flash ever reaches it, that image isn't a legacy Pascal VBIOS and this approach wouldn't apply anyway.

All four are conditional-jump NOPs: the verifier still runs fully (output params populated), only its abort decisions are ignored, so control always reaches the write.

- Binary: `work/nvflash/dl/nvflash-linux-x64-nocert` (orig sha256 754693fb…, patched 06a06d83…). Kept out of src/ (tool artifact, not game-derived).
- **Flashing is still gated on the recovery caveat above** — a programmer remains the safety net for a cold-boot POST hang after the IFR change.
