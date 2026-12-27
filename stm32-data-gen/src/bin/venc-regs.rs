//! Generates `data/registers/venc_v1.yaml` (STM32N6 VENC) with register fields.
//!
//! The SVD describes every VENC register as one 32-bit `SWREG_FIELD`, and
//! RM0486 refers to the VeriSilicon documentation for the fields. The field
//! layout comes from the `H1REG(...)` tables of the VeriSilicon encoder in
//! STM32CubeN6 (`Middlewares/Third_Party/VideoEncoder/inc`, BSD-3-Clause),
//! which `./d download-all` puts in `sources/venc`.
//!
//! - The register list, register descriptions and access come from
//!   `sources/svd/stm32n657.svd`. Registers that the SVD doesn't have
//!   (reserved in RM0486) are dropped.
//! - Field names, positions and descriptions come from the CubeN6 tables.
//!   `HEnc` is stripped and the names are converted to upper snake case.
//! - A field that covers a whole register gives the register its name, there is
//!   no fieldset. The other registers keep their `SWREG` number as name.
//! - Tables become arrays (see `ARRAYS`), the penalties of the segments become
//!   arrays of blocks (see `SEGMENTS`).
//! - The tables are shared with VP8 encoders. The N6 encoder only does H.264
//!   and JPEG, so fields the driver only writes for VP8 are dropped (see
//!   `DROP`), as are the checkpoint rate control fields that the H.264
//!   multi-reference fields replaced (the driver only writes `CPDist` = 0).
//! - H.264 and JPEG use some registers differently, so registers and fields may
//!   overlap.
//!
//! Usage: `cargo run --release --bin venc-regs`

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;

use anyhow::{Context, Result, ensure};
use chiptool::ir::{
    Access, Array, BitOffset, Block, BlockItem, BlockItemBlock, BlockItemInner, Field, FieldSet, IR, Register,
    RegularArray,
};
use lazy_regex::regex;
use regex::RegexSet;

const SVD: &str = "sources/svd/stm32n657.svd";
const OUTPUT: &str = "data/registers/venc_v1.yaml";
const TABLES: &[&str] = &["sources/venc/encswhwregisters.h", "sources/venc/reg_table_v7.h"];

/// Table fields that don't apply to the N6 encoder.
const DROP: &[&str] = &[
    // VP8 only.
    r"Vp8",
    r"^HEncBaseRef(Lum|Chr)2(_MSB)?$",
    r"^HEncBasePartition\d(_MSB)?$",
    // Checkpoint rate control, overlaps the H.264 multi-reference fields.
    r"^HEncCP(\d+WordTarget|WordError\d+|DeltaQp\d+)$",
    // Not a register, marks the end of the table.
    r"^HEncRegisterAmount$",
];

/// VP8 fields that the driver writes for H.264 too, with their description.
const KEEP: &[(&str, &str)] = &[
    (
        "HEncVp8SegmentEnable",
        "Enable for segmentation, the segment map is at BASE_VP8_SEGMENT_MAP. Used for H.264 too.",
    ),
    (
        "HEncVp8SegmentMapUpdate",
        "Enable for segment map update. Map is different from previous frame and is written in stream. Used for H.264 too.",
    ),
    (
        "HEncBaseVp8SegmentMap",
        "Base address for the segment map, segmentId 2-bits/macroblock. Used for H.264 too. Overlaps JPEG_QUANT_LUMA.",
    ),
];

/// Name and description of the register arrays. The fields of the elements are called `<name>1`,
/// `<name>2`... or `<name>1_<field>`, `<name>2_<field>`..., which gives the position and length.
#[rustfmt::skip]
const ARRAYS: &[(&str, &str)] = &[
    ("ROI", "ROI area."),
    ("JPEG_QUANT_LUMA", "JPEG luma quantization table, 4 values per register."),
    ("JPEG_QUANT_CHROMA", "JPEG chroma quantization table, 4 values per register."),
    ("DMV_PENALTY", "DMV 4p/1p penalty table, 4 values per register."),
    ("DMV_QPEL_PENALTY", "DMV qpel penalty table, 4 values per register."),
];

/// Segments with the same registers. The fields are called `SEG<number>_<field>`.
struct Segments {
    /// Name of the block.
    name: &'static str,
    numbers: RangeInclusive<u32>,
    /// Name and description, neither is in the CubeN6 tables.
    regs: &'static [(&'static str, &'static str)],
}

#[rustfmt::skip]
const SEGMENTS: &[Segments] = &[
    Segments {
        name: "SEG",
        numbers: 1..=3,
        regs: &[
            ("INTRA_PENALTY0", "Intra 16x16 mode 0-2 penalties."),
            ("INTRA_PENALTY1", "Intra 16x16 mode 3 and intra 4x4 mode 0-1 penalties."),
            ("INTRA_PENALTY2", "Intra 4x4 mode 2-4 penalties."),
            ("INTRA_PENALTY3", "Intra 4x4 mode 5-7 penalties."),
            ("INTRA_PENALTY4", "Intra 4x4 mode 8-9 penalties and previous mode favor."),
            ("COST", "Bit cost of inter type and intra 16x16 favor."),
            ("FAVOR", "Inter favor, skip and golden penalties."),
            ("SPLIT_PENALTY0", "Split 8x4, 8x8 and 16x8 penalties."),
            ("SPLIT_PENALTY1", "Split 4x4, split zero and DMV penalties."),
            ("DZ_RATE0", "Deadzone rate multipliers of planes 0-1."),
            ("DZ_RATE1", "Deadzone rate multipliers of planes 2-3."),
            ("DZ_SKIP_RATE", "Deadzone skip rates and DMV cost."),
        ],
    },
    Segments {
        name: "SEG_EXT",
        numbers: 4..=31,
        regs: &[
            ("FAVOR0", "Golden penalty, intra 16x16 and previous mode favor."),
            ("FAVOR1", "Inter favor and skip penalty."),
            ("SPLIT_PENALTY0", "Split 8x4, 8x8 and 16x8 penalties."),
            ("SPLIT_PENALTY1", "Split 4x4 and DMV penalties."),
        ],
    },
];

fn main() -> Result<()> {
    let mut venc = Venc::new(svd::read_registers()?);
    let reg_count = venc.regs.len();
    let dropped = venc.add_fields(read_tables()?)?;

    for (name, description) in ARRAYS {
        venc.convert_array(name, description)?;
    }
    for segments in SEGMENTS {
        venc.convert_segments(segments)?;
    }
    venc.convert_rest()?;

    std::fs::write(OUTPUT, serde_yaml::to_string(&venc.into_ir()?)?)?;
    println!("wrote {OUTPUT}: {reg_count} registers, {dropped} fields dropped (not for N6 or in a reserved register)");
    Ok(())
}

/// A register that isn't converted yet.
struct Reg {
    name: String,
    description: Option<String>,
    access: Access,
    fields: Vec<Field>,
}

/// The part of a register that belongs to an array element.
struct Element {
    number: u32,
    access: Access,
    fields: Vec<Field>,
}

struct Venc {
    /// The registers that aren't converted yet, by number.
    regs: BTreeMap<u32, Reg>,
    /// The converted registers.
    items: Vec<BlockItem>,
    /// The fieldsets and blocks of the converted registers.
    ir: IR,
}

impl Venc {
    fn new(regs: BTreeMap<u32, Reg>) -> Self {
        Self {
            regs,
            items: Vec::new(),
            ir: IR::new(),
        }
    }

    /// Adds the fields to their registers and returns the number of dropped fields.
    fn add_fields(&mut self, fields: Vec<TableField>) -> Result<usize> {
        let drop = RegexSet::new(DROP)?;
        let mut dropped = BTreeSet::new();
        for mut field in fields {
            let keep = KEEP.iter().find(|(name, _)| *name == field.name);
            if let Some((_, description)) = keep {
                field.description = description.to_string();
            }
            let wanted = keep.is_some() || !drop.is_match(&field.name);
            match self.regs.get_mut(&(field.offset / 4)) {
                Some(reg) if wanted => reg.fields.push(field.into_field()?),
                _ => {
                    dropped.insert(field.name);
                }
            }
        }
        Ok(dropped.len())
    }

    /// Converts the registers with the fields `<name>1`, `<name>2`... to an array.
    fn convert_array(&mut self, name: &str, description: &str) -> Result<()> {
        let mut elements = Vec::new();
        while let Some(element) = self.take_element(&format!("{name}{}", elements.len() + 1)) {
            elements.push(element);
        }
        let first = elements.first().with_context(|| format!("no {name}1"))?.number;
        let access = elements[0].access.clone();
        let len = elements.len() as u32;

        let mut fieldset = None;
        for (number, element) in (first..).zip(elements) {
            ensure!(element.number == number, "{name}: SWREG{number} is missing");
            ensure!(element.access == access, "{name}: access of SWREG{number} differs");
            if !is_whole_register(&element.fields) {
                fieldset = Some(self.add_fieldset(name, Some(description), element.fields)?);
            }
        }
        self.items.push(BlockItem {
            array: array(len, 4),
            ..item(
                name,
                Some(format!("SWREG{first}-{}: {description}", first + len - 1)),
                first,
                register(access, fieldset),
            )
        });
        Ok(())
    }

    /// Converts the registers of the segments to an array of blocks.
    fn convert_segments(&mut self, segments: &Segments) -> Result<()> {
        let Segments { name, numbers, regs } = segments;
        let (start, end) = (numbers.start(), numbers.end());

        let mut elements = Vec::new();
        for segment in numbers.clone() {
            for _ in *regs {
                let element = self.take_element(&format!("SEG{segment}"));
                elements.push(element.with_context(|| format!("not enough registers for segment {segment}"))?);
            }
        }
        let first = elements[0].number;
        let last = first + elements.len() as u32 - 1;

        let mut block_items = BTreeMap::new();
        for (i, element) in elements.into_iter().enumerate() {
            let number = first + i as u32;
            ensure!(element.number == number, "{name}: SWREG{number} is missing");
            ensure!(
                element.access == Access::ReadWrite,
                "{name}: SWREG{number} isn't read-write"
            );

            let index = i % regs.len();
            let (reg, description) = regs[index];
            let fieldset = self.add_fieldset(&format!("{name}_{reg}"), Some(description), element.fields)?;
            let inner = register(Access::ReadWrite, Some(fieldset));
            block_items.insert(index, item(reg, Some(description.to_string()), index as u32, inner));
        }
        self.ir.blocks.insert(
            name.to_string(),
            Block {
                extends: None,
                description: Some(format!("Penalties of one of the segments {start}-{end}.")),
                items: block_items.into_values().collect(),
            },
        );
        self.items.push(BlockItem {
            array: array(end - start + 1, regs.len() as u32 * 4),
            ..item(
                name,
                Some(format!(
                    "SWREG{first}-{last}: Penalties of segments {start}-{end}, index 0 is segment {start}."
                )),
                first,
                BlockItemInner::Block(BlockItemBlock {
                    block: name.to_string(),
                }),
            )
        });
        Ok(())
    }

    /// Converts the registers that aren't part of an array.
    fn convert_rest(&mut self) -> Result<()> {
        for (number, mut reg) in std::mem::take(&mut self.regs) {
            let item = if is_whole_register(&reg.fields) {
                let field = reg.fields.remove(0);
                let description = field.description.map(|d| format!("SWREG{number}: {}", capitalize(&d)));
                item(&field.name, description, number, register(reg.access, None))
            } else if reg.fields.is_empty() {
                item(&reg.name, reg.description, number, register(reg.access, None))
            } else {
                let fieldset = self.add_fieldset(&reg.name, reg.description.as_deref(), reg.fields)?;
                item(&reg.name, reg.description, number, register(reg.access, Some(fieldset)))
            };
            self.items.push(item);
        }
        Ok(())
    }

    fn into_ir(mut self) -> Result<IR> {
        let block = Block {
            extends: None,
            description: Some("Video encoder.".to_string()),
            items: self.items,
        };
        self.ir.blocks.insert("VENC".to_string(), block);
        chiptool::transform::sort::Sort {}.run(&mut self.ir)?;
        Ok(self.ir)
    }

    /// Takes the fields of an array element out of the first register that has some. The register is
    /// removed when no fields are left. The name of the element is stripped from the field names, and
    /// its index from the descriptions.
    fn take_element(&mut self, name: &str) -> Option<Element> {
        let in_element = |field: &Field| name_in_element(&field.name, name).is_some();
        let (&number, reg) = self
            .regs
            .iter_mut()
            .find(|(_, reg)| reg.fields.iter().any(in_element))?;

        let (mut fields, rest): (Vec<_>, Vec<_>) = reg.fields.drain(..).partition(in_element);
        for field in &mut fields {
            field.name = name_in_element(&field.name, name)?.to_string();
            field.description = field.description.as_deref().map(strip_index);
        }
        let access = reg.access.clone();
        if rest.is_empty() {
            self.regs.remove(&number);
        } else {
            reg.fields = rest;
        }
        Some(Element { number, access, fields })
    }

    /// Adds a fieldset and returns its name. If there is the same one already, that is used.
    fn add_fieldset(&mut self, name: &str, description: Option<&str>, fields: Vec<Field>) -> Result<String> {
        let mut names = BTreeSet::new();
        for field in &fields {
            ensure!(names.insert(&field.name), "{name}: duplicate field {}", field.name);
        }
        let fieldset = FieldSet {
            extends: None,
            description: description.map(str::to_string),
            bit_size: 32,
            fields,
        };
        if let Some((same, _)) = self.ir.fieldsets.iter().find(|(_, old)| **old == fieldset) {
            return Ok(same.clone());
        }
        let old = self.ir.fieldsets.insert(name.to_string(), fieldset);
        ensure!(old.is_none(), "{name}: the registers have different fields");
        Ok(name.to_string())
    }
}

fn item(name: &str, description: Option<String>, number: u32, inner: BlockItemInner) -> BlockItem {
    BlockItem {
        name: name.to_string(),
        description,
        array: None,
        byte_offset: number * 4,
        inner,
    }
}

fn array(len: u32, stride: u32) -> Option<Array> {
    Some(Array::Regular(RegularArray { len, stride }))
}

fn register(access: Access, fieldset: Option<String>) -> BlockItemInner {
    BlockItemInner::Register(Register {
        access,
        bit_size: 32,
        fieldset,
    })
}

/// Whether there is only one field that covers the whole register, so no fieldset is needed.
fn is_whole_register(fields: &[Field]) -> bool {
    matches!(fields, [field] if field.bit_size == 32)
}

/// The name of a field inside of an array element, empty if the element is the field:
/// `ROI1_TOP` -> `TOP` for `ROI1`, `DMV_PENALTY1` -> `` for `DMV_PENALTY1`
fn name_in_element<'a>(field: &'a str, element: &str) -> Option<&'a str> {
    match field.strip_prefix(element)? {
        "" => Some(""),
        rest => rest.strip_prefix('_'),
    }
}

/// `Segment 1: Skip penalty` -> `Skip penalty`, `1st ROI area qp+=Roi1DeltaQp` -> `ROI area qp+=ROIx_DELTA_QP`
fn strip_index(description: &str) -> String {
    let description = regex!(r"^(Segment ?\d+: |1st |2nd )").replace(description, "");
    regex!(r"Roi\dDeltaQp")
        .replace(&description, "ROIx_DELTA_QP")
        .into_owned()
}

fn capitalize(s: &str) -> String {
    s[..1].to_ascii_uppercase() + &s[1..]
}

/// One `H1REG(name, base, mask, lsb, trace, rw, desc)` entry.
struct TableField {
    name: String,
    offset: u32,
    mask: u32,
    lsb: u32,
    description: String,
}

impl TableField {
    fn into_field(self) -> Result<Field> {
        let bit_size = self.mask.count_ones();
        // The mask must be one run of `bit_size` ones that starts at `lsb`.
        ensure!(
            self.mask.trailing_zeros() == self.lsb && self.mask.leading_zeros() + bit_size + self.lsb == 32,
            "{}: mask {:#010x} doesn't match lsb {}",
            self.name,
            self.mask,
            self.lsb
        );
        Ok(Field {
            name: field_name(&self.name),
            description: (!self.description.is_empty()).then_some(self.description),
            bit_offset: BitOffset::Regular(self.lsb),
            bit_size,
            array: None,
            enumm: None,
        })
    }
}

/// `HEncIRQRfcBufOverflow` -> `IRQ_RFC_BUF_OVERFLOW`
fn field_name(name: &str) -> String {
    let name = name.strip_prefix("HEnc").unwrap_or(name);
    // `IRQRfcBufOverflow` -> `IRQ_RfcBufOverflow`
    let name = regex!("([A-Z])([A-Z][a-z])").replace_all(name, "${1}_${2}");
    // `IRQ_RfcBufOverflow` -> `IRQ_Rfc_Buf_Overflow`
    let name = regex!("([a-z0-9])([A-Z])").replace_all(&name, "${1}_${2}");
    name.to_ascii_uppercase()
}

/// The fields in the CubeN6 tables.
fn read_tables() -> Result<Vec<TableField>> {
    let comment = regex!(r"(?s)/\*.*?\*/");
    let entry = regex!(
        r#"(?x)
        H1REG\(
            \s* (\w+) \s*,             # name
            \s* (\w+) \s*,             # base
            \s* (\w+) \s*,             # mask
            \s* (\d+) \s*,             # lsb
            \s* \d+ \s*,               # trace
            \s* (?:RO|WO|RW) \s*,      # rw
            \s* "([^"]*)" \s*          # desc
        \)"#
    );

    let mut fields = Vec::new();
    for table in TABLES {
        let text =
            std::fs::read_to_string(table).with_context(|| format!("reading {table}, run `./d download-all`"))?;
        let text = comment.replace_all(&text, "");

        let fields_before = fields.len();
        for c in entry.captures_iter(&text) {
            fields.push(TableField {
                name: c[1].to_string(),
                offset: parse_int(&c[2])?,
                mask: parse_int(&c[3])?,
                lsb: c[4].parse()?,
                description: c[5].trim().to_string(),
            });
        }

        // Every `H1REG(` except the macro definition must have been parsed.
        let found = fields.len() - fields_before;
        let total = text.matches("H1REG(").count() - text.matches("define H1REG(").count();
        ensure!(found == total, "{table}: parsed {found} of {total} H1REG entries");
    }
    // The order differs between registers with the same layout.
    fields.sort_by_key(|f| (f.offset, f.lsb));
    Ok(fields)
}

fn parse_int(s: &str) -> Result<u32> {
    let s = s.trim();
    Ok(match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u32::from_str_radix(hex, 16)?,
        None => s.parse()?,
    })
}

/// Reads the registers from the SVD. chiptool can't be used, it ignores the access of the fields.
mod svd {
    use std::collections::BTreeMap;

    use anyhow::{Context, Result};
    use chiptool::ir::Access;
    use chiptool::util::respace;
    use serde::Deserialize;

    use super::{Reg, SVD, parse_int};

    /// The VENC registers in the SVD, by number.
    pub fn read_registers() -> Result<BTreeMap<u32, Reg>> {
        let xml = std::fs::read_to_string(SVD).with_context(|| format!("reading {SVD}, run `./d download-all`"))?;
        let device: Device = quick_xml::de::from_str(&xml)?;
        let venc = device
            .peripherals
            .peripheral
            .into_iter()
            .find(|p| p.name == "VENC")
            .context("no VENC peripheral in the SVD")?;

        let mut regs = BTreeMap::new();
        for reg in venc.registers.context("VENC has no registers")?.register {
            // The register access is usually only given on its single field.
            let access = reg
                .access
                .or_else(|| reg.fields.and_then(|f| f.field.into_iter().find_map(|f| f.access)));
            let access = match access.as_deref() {
                Some("read-only") => Access::Read,
                Some("write-only") => Access::Write,
                _ => Access::ReadWrite,
            };
            let name = reg.name.strip_prefix("VENC_").unwrap_or(&reg.name).to_string();
            let description = reg.description.map(|d| respace(&d));
            regs.insert(
                parse_int(&reg.address_offset)? / 4,
                Reg {
                    name,
                    description,
                    access,
                    fields: Vec::new(),
                },
            );
        }
        Ok(regs)
    }

    #[derive(Deserialize)]
    struct Device {
        peripherals: Peripherals,
    }

    #[derive(Deserialize)]
    struct Peripherals {
        peripheral: Vec<Peripheral>,
    }

    #[derive(Deserialize)]
    struct Peripheral {
        name: String,
        registers: Option<Registers>,
    }

    #[derive(Deserialize)]
    struct Registers {
        #[serde(default)]
        register: Vec<SvdRegister>,
    }

    #[derive(Deserialize)]
    struct SvdRegister {
        name: String,
        description: Option<String>,
        #[serde(rename = "addressOffset")]
        address_offset: String,
        access: Option<String>,
        fields: Option<SvdFields>,
    }

    #[derive(Deserialize)]
    struct SvdFields {
        #[serde(default)]
        field: Vec<SvdField>,
    }

    #[derive(Deserialize)]
    struct SvdField {
        access: Option<String>,
    }
}
