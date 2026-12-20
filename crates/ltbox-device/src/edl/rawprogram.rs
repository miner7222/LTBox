//! Rawprogram/patch XML flashing: node planning, the pre-write geometry
//! preflight, LUN capacity bounds and the Firehose transfer itself.

use super::*;
use ltbox_core::{live_debug_tr, live_tr};

/// A validated `start_sector`: an absolute sector, or `NUM_DISK_SECTORS-N[.]`
/// (the programmer resolves the latter against the disk size).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StartSector {
    Abs(u64),
    FromEnd(u64),
}

impl StartSector {
    /// Absolute sector on a LUN of `lun_sectors` sectors; `None` when a
    /// disk-relative start lies before sector 0.
    fn resolve(self, lun_sectors: u64) -> Option<u64> {
        match self {
            Self::Abs(sector) => Some(sector),
            Self::FromEnd(back) => lun_sectors.checked_sub(back),
        }
    }

    /// The same position moved `sectors` further on.
    fn offset(self, sectors: u64, ctx: &str) -> Result<Self> {
        let overflow = || EdlError::Session(format!("{ctx}: start_sector offset overflows"));
        match self {
            Self::Abs(sector) => sector.checked_add(sectors).map(Self::Abs).ok_or_else(overflow),
            Self::FromEnd(back) => back.checked_sub(sectors).map(Self::FromEnd).ok_or_else(|| {
                EdlError::Session(format!(
                    "{ctx}: start_sector NUM_DISK_SECTORS-{back} plus {sectors} sectors lies past the end of the disk"
                ))
            }),
        }
    }
}

/// Accept only ASCII decimal digits or exactly `NUM_DISK_SECTORS-<digits>` with
/// an optional trailing `.`, which are the only forms stock rawprograms use.
/// Anything else is refused rather than skipping the bounds and keep-data checks.
pub(super) fn parse_start_sector(raw: &str, ctx: &str) -> Result<StartSector> {
    let bad = |why: &str| EdlError::Session(format!("{ctx}: invalid start_sector {raw:?}: {why}"));
    let number = |digits: &str| -> Result<u64> {
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad(
                "expected decimal digits or NUM_DISK_SECTORS-<digits>[.]",
            ));
        }
        digits
            .parse::<u64>()
            .map_err(|_| bad("value overflows u64"))
    };
    let trimmed = raw.trim();
    match trimmed.strip_prefix("NUM_DISK_SECTORS-") {
        Some(rest) => number(rest.strip_suffix('.').unwrap_or(rest)).map(StartSector::FromEnd),
        None => number(trimmed).map(StartSector::Abs),
    }
}

/// Parsed before any destructive command; device-side expressions stay verbatim.
struct PatchNodePlan {
    byte_off: u64,
    slot: u8,
    lun: u8,
    size: u64,
    start_sector: String,
    start: StartSector,
    value: String,
}

fn check_sector_size(node: &roxmltree::Node<'_, '_>, path: &Path, expected: u64) -> Result<()> {
    if let Some(raw) = node.attribute("SECTOR_SIZE_IN_BYTES")
        && raw.trim().parse::<u64>() != Ok(expected)
    {
        let pos = node.document().text_pos_at(node.range().start);
        return Err(EdlError::Session(format!(
            "{}:{pos} <{}>: SECTOR_SIZE_IN_BYTES='{raw}' does not match session sector size {expected}",
            path.display(),
            node.tag_name().name()
        )));
    }
    Ok(())
}

fn plan_patch_xml(xml_path: &Path, sector_size: u64) -> Result<Vec<PatchNodePlan>> {
    let xml_content = ltbox_core::xml::read(xml_path)?;
    let doc = ltbox_core::xml::parse(&xml_content).map_err(|e| {
        EdlError::Session(format!("XML parse error in {}: {e}", xml_path.display()))
    })?;
    let mut plans = Vec::new();
    for node in doc.descendants().filter(|node| {
        node.tag_name().name().eq_ignore_ascii_case("patch")
            && node.attribute("filename") == Some("DISK")
    }) {
        let ctx = "<patch>";
        check_sector_size(&node, xml_path, sector_size)?;
        require_destructive_coords(&node, ctx)?;
        for attr in ["byte_offset", "size_in_bytes", "value"] {
            if node.attribute(attr).is_none_or(|s| s.trim().is_empty()) {
                let pos = node.document().text_pos_at(node.range().start);
                return Err(EdlError::Session(format!(
                    "{}:{pos} {ctx}: missing required {attr} on a DISK patch",
                    xml_path.display()
                )));
            }
        }
        let start_sector = node.attribute("start_sector").unwrap().to_owned();
        let start = parse_start_sector(&start_sector, ctx)?;
        plans.push(PatchNodePlan {
            byte_off: parse_xml_attr(&node, "byte_offset", 0, ctx)?,
            lun: parse_xml_attr(&node, "physical_partition_number", 0, ctx)?,
            slot: parse_xml_attr(&node, "slot", 0, ctx)?,
            size: parse_xml_attr(&node, "size_in_bytes", 0, ctx)?,
            start_sector,
            start,
            value: node.attribute("value").unwrap().to_owned(),
        });
    }
    Ok(plans)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WipeErasePlanEntry {
    pub(super) label: String,
    pub(super) lun: u8,
    pub(super) start_sector: String,
    pub(super) num_sectors: usize,
}

impl WipeErasePlanEntry {
    fn log_line(&self) -> String {
        self.log_line_with_template(&tr("log_edl_pre_erase_cmd"))
    }

    fn log_line_with_template(&self, template: &str) -> String {
        format!(
            "[EDL] {}",
            ltbox_core::i18n::format_template(
                template,
                &[
                    ("label", self.label.clone()),
                    ("lun", self.lun.to_string()),
                    ("start", self.start_sector.clone()),
                    ("sectors", self.num_sectors.to_string()),
                ]
            )
        )
    }
}

/// A rawprogram `<program>` node resolved against its image file, with no
/// device I/O. Shared by the preflight and the transfer.
#[derive(Debug, PartialEq, Eq)]
enum ProgramNodePlan<'a> {
    /// GPT placeholder or empty entry (qdl CLI `parse_program_cmd`).
    Skip,
    /// The package does not ship the referenced image.
    MissingImage {
        label: String,
        image_path: PathBuf,
    },
    Write(ProgramWrite<'a>),
}

#[derive(Debug, PartialEq, Eq)]
struct ProgramWrite<'a> {
    label: String,
    image_path: PathBuf,
    lun: u8,
    slot: u8,
    start_sector: String,
    num_sectors: usize,
    source: ProgramSource<'a>,
}

#[derive(Debug, PartialEq, Eq)]
enum ProgramSource<'a> {
    File { file_len: u64, byte_offset: u64 },
    VerifiedAbl(&'a [u8]),
}

impl ProgramWrite<'_> {
    // Stock XML can mark raw images sparse. Inspect the actual source, including
    // split-super files and pinned ABL bytes, before applying any file offset.
    fn check_image_format(&self, xml_path: &Path) -> Result<()> {
        use super::SPARSE_MAGIC;
        use std::io::Read;
        let sparse = match self.source {
            ProgramSource::VerifiedAbl(bytes) => bytes.starts_with(&SPARSE_MAGIC),
            ProgramSource::File { file_len, .. } => {
                let mut header = [0; 4];
                let len = file_len.min(4) as usize;
                std::fs::File::open(&self.image_path)
                    .and_then(|mut file| file.read_exact(&mut header[..len]))
                    .map_err(|e| {
                        EdlError::Session(format!(
                            "{} <program label={}>: cannot read {}: {e}",
                            xml_path.display(),
                            self.label,
                            self.image_path.display()
                        ))
                    })?;
                header == SPARSE_MAGIC
            }
        };
        if sparse {
            return Err(EdlError::Session(format!(
                "{} <program label={}>: {} is an Android sparse image; sparse expansion is not supported",
                xml_path.display(),
                self.label,
                self.image_path.display()
            )));
        }
        Ok(())
    }
}

fn plan_program_node<'a>(
    node: &roxmltree::Node<'_, '_>,
    xml_dir: &Path,
    sector_size: u64,
    verified_abl: Option<&'a [u8]>,
) -> Result<ProgramNodePlan<'a>> {
    let label = node.attribute("label").unwrap_or("").trim().to_string();
    let filename = node.attribute("filename").unwrap_or("").trim();
    let ctx = format!("<program label={label}>");
    let num_sectors: usize = parse_xml_attr(node, "num_partition_sectors", 0usize, &ctx)?;
    if filename.is_empty() || num_sectors == 0 {
        return Ok(ProgramNodePlan::Skip);
    }

    require_destructive_coords(node, &ctx)?;
    let lun: u8 = parse_xml_attr(node, "physical_partition_number", 0u8, &ctx)?;
    let slot: u8 = parse_xml_attr(node, "slot", 0u8, &ctx)?;
    let start_sector = node.attribute("start_sector").unwrap_or("0").to_string();
    parse_start_sector(&start_sector, &ctx)?;
    let file_sector_offset: u64 = parse_xml_attr(node, "file_sector_offset", 0u64, &ctx)?;

    let image_path = ltbox_core::safe_path::safe_join(xml_dir, filename)
        .map_err(|e| EdlError::Session(e.to_string()))?;
    let pinned = verified_abl.filter(|_| label == "abl_a");
    if pinned.is_none() && !image_path.exists() {
        return Ok(ProgramNodePlan::MissingImage { label, image_path });
    }
    // The transfer zero-pads to `num_sectors`, so an empty file would zero the
    // whole partition and a directory would fail mid-flash. Refuse both now.
    let file_len = {
        let meta = std::fs::metadata(&image_path)?;
        if !meta.is_file() {
            return Err(EdlError::Session(format!(
                "{ctx}: {} is not a regular file",
                image_path.display()
            )));
        }
        meta.len()
    };
    if file_len == 0 {
        return Err(EdlError::Session(format!(
            "{ctx}: {} is empty; refusing to write {num_sectors} zero-filled sectors",
            image_path.display()
        )));
    }

    let mut byte_offset = 0;
    if file_sector_offset > 0 {
        // Untrusted XML: a wrapped product would flash the wrong region of the
        // image, and an offset past EOF would feed Firehose stale data.
        byte_offset = sector_size.checked_mul(file_sector_offset).ok_or_else(|| {
            EdlError::Session(format!(
                "{ctx}: file_sector_offset {file_sector_offset} \
                     × sector_size {sector_size} overflows u64"
            ))
        })?;
        if byte_offset >= file_len {
            return Err(EdlError::Session(format!(
                "{ctx}: file_sector_offset {file_sector_offset} \
                 (byte offset {byte_offset}) >= image length {file_len} \
                 for {}",
                image_path.display(),
            )));
        }
    }

    let source = if let Some(bytes) = pinned {
        // The GUI verified this complete image before opening the transfer.
        // Check the negotiated sector size as well as the XML geometry.
        if file_len != bytes.len() as u64
            || file_sector_offset != 0
            || (num_sectors as u64).saturating_mul(sector_size) < file_len
        {
            return Err(EdlError::Session(format!(
                "{ctx}: cannot program the complete verified ABL"
            )));
        }
        ProgramSource::VerifiedAbl(bytes)
    } else {
        ProgramSource::File {
            file_len,
            byte_offset,
        }
    };
    Ok(ProgramNodePlan::Write(ProgramWrite {
        label,
        image_path,
        source,
        lun,
        slot,
        start_sector,
        num_sectors,
    }))
}

#[derive(Debug, PartialEq, Eq)]
struct EraseNodePlan {
    lun: u8,
    start_sector: String,
    num_sectors: usize,
    efisp: bool,
}

/// A rawprogram `<erase>` node's coordinates, or `None` for an empty erase.
fn plan_erase_node(node: &roxmltree::Node<'_, '_>) -> Result<Option<EraseNodePlan>> {
    let ctx = "<erase>";
    let num_sectors: usize = parse_xml_attr(node, "num_partition_sectors", 0usize, ctx)?;
    if num_sectors == 0 {
        return Ok(None);
    }
    require_destructive_coords(node, ctx)?;
    let lun: u8 = parse_xml_attr(node, "physical_partition_number", 0u8, ctx)?;
    let start_sector = node.attribute("start_sector").unwrap_or("0").to_string();
    parse_start_sector(&start_sector, ctx)?;
    Ok(Some(EraseNodePlan {
        lun,
        start_sector,
        num_sectors,
        efisp: node
            .attribute("label")
            .is_some_and(|label| label.trim() == "efisp"),
    }))
}

#[derive(Debug)]
struct ProtectedRange {
    lun: u8,
    start: StartSector,
    num_sectors: u64,
    label: String,
}

fn ranges_overlap(start: u64, num: u64, other_start: u64, other_num: u64) -> Result<bool> {
    let end = start
        .checked_add(num)
        .ok_or_else(|| EdlError::Session("sector range overflow".into()))?;
    let other_end = other_start
        .checked_add(other_num)
        .ok_or_else(|| EdlError::Session("sector range overflow".into()))?;
    Ok(num != 0 && other_num != 0 && start < other_end && other_start < end)
}

type Source<'a> = (&'a Path, roxmltree::Document<'a>);

fn documents(xmls: &[RawprogramXml]) -> Result<Vec<Source<'_>>> {
    xmls.iter()
        .map(|xml| Ok((xml.path(), xml.document()?)))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawprogramMode {
    KeepData,
    Wipe,
    Verbatim,
}

#[derive(Debug)]
enum Step<'a> {
    Program(ProgramNodePlan<'a>),
    Erase(EraseNodePlan),
    Protected(String),
}

fn collect_protected_ranges(program_xmls: &[Source<'_>]) -> Result<Vec<ProtectedRange>> {
    let mut ranges = Vec::new();
    for (_, doc) in program_xmls {
        for node in doc.descendants() {
            let kind = node.tag_name().name();
            if !kind.eq_ignore_ascii_case("program") && !kind.eq_ignore_ascii_case("erase") {
                continue;
            }
            let label = node.attribute("label").unwrap_or("").trim();
            if !EdlSession::keep_data_skip_labels(label) {
                continue;
            }
            let ctx = format!("<{kind} label={label}>");
            let num_sectors = parse_xml_attr(&node, "num_partition_sectors", 0u64, &ctx)?;
            if num_sectors == 0 {
                continue;
            }
            require_destructive_coords(&node, &ctx)?;
            let lun = parse_xml_attr(&node, "physical_partition_number", 0u8, &ctx)?;
            let start = parse_start_sector(node.attribute("start_sector").unwrap_or(""), &ctx)?;
            if let StartSector::Abs(sector) = start {
                ranges_overlap(sector, num_sectors, sector, num_sectors)?;
            }
            ranges.push(ProtectedRange {
                lun,
                start,
                num_sectors,
                label: label.to_string(),
            });
        }
    }
    Ok(ranges)
}

/// Compare half-open sector ranges on one LUN. Disk-relative starts resolve
/// against `lun_sectors`; when it is unknown and a protected range exists on
/// the LUN, any disk-relative start makes the comparison impossible, so the
/// plan fails closed instead of assuming no overlap.
fn protected_overlap<'r>(
    ranges: &'r [ProtectedRange],
    ctx: &str,
    lun: u8,
    start: StartSector,
    num_sectors: u64,
    lun_sectors: Option<u64>,
) -> Result<Option<&'r str>> {
    for range in ranges.iter().filter(|range| range.lun == lun) {
        let (first, other) = match (start, range.start, lun_sectors) {
            (StartSector::Abs(a), StartSector::Abs(b), _) => (a, b),
            (_, _, Some(total)) => (
                resolve_start(ctx, lun, start, total)?,
                resolve_start(ctx, lun, range.start, total)?,
            ),
            (_, _, None) => {
                return Err(EdlError::Session(format!(
                    "{ctx}: keep-data cannot be verified on LUN {lun}: its size is unknown \
                     (no readable GPT header) and a start_sector is relative to the disk end; \
                     use wipe mode"
                )));
            }
        };
        if ranges_overlap(first, num_sectors, other, range.num_sectors)? {
            return Ok(Some(&range.label));
        }
    }
    Ok(None)
}

fn resolve_start(ctx: &str, lun: u8, start: StartSector, lun_sectors: u64) -> Result<u64> {
    start.resolve(lun_sectors).ok_or_else(|| {
        EdlError::Session(format!(
            "{ctx}: start_sector {start:?} lies before the start of LUN {lun} ({lun_sectors} sectors)"
        ))
    })
}

impl PatchNodePlan {
    /// Bound a DISK patch against the LUN and, in keep-data mode, against the
    /// protected ranges. An unknown LUN size skips the bound only.
    fn check(
        &self,
        ranges: &[ProtectedRange],
        sector_size: u64,
        keep: bool,
        lun_sectors: Option<u64>,
    ) -> Result<()> {
        // A patch with no size cannot be bounded; refuse it in every mode.
        if sector_size == 0 || self.size == 0 {
            return Err(EdlError::Session(
                "Invalid DISK patch size or sector size".into(),
            ));
        }
        // byte_offset can span whole sectors. Round only the exclusive end up.
        let overflow = || EdlError::Session("DISK patch range overflow".into());
        let first = self.byte_off / sector_size;
        let end = self
            .byte_off
            .checked_add(self.size)
            .ok_or_else(overflow)?
            .div_ceil(sector_size);
        let ctx = format!("<patch> LUN {}", self.lun);
        // The device resolves the start as written, before the byte offset:
        // it must lie on the disk by itself.
        if let Some(total) = lun_sectors {
            resolve_start(&ctx, self.lun, self.start, total)?;
        }
        let start = self.start.offset(first, &ctx)?;
        let span = end - first;
        if let Some(total) = lun_sectors {
            ensure_range_within_lun(&ctx, self.lun, start, span, total)?;
        }
        if keep
            && let Some(label) =
                protected_overlap(ranges, &ctx, self.lun, start, span, lun_sectors)?
        {
            return Err(EdlError::Session(format!(
                "DISK patch on LUN {} at {start:?} overlaps protected {label}",
                self.lun
            )));
        }
        Ok(())
    }
}

fn plan_erase_step(
    node: &roxmltree::Node<'_, '_>,
    keep: bool,
    ranges: &[ProtectedRange],
    mut lun_sectors: impl FnMut(u8) -> Result<Option<u64>>,
) -> Result<Option<Step<'static>>> {
    let label = node.attribute("label").unwrap_or("").trim();
    if keep && EdlSession::keep_data_skip_labels(label) {
        return Ok(Some(Step::Protected(label.to_owned())));
    }
    let Some(plan) = plan_erase_node(node)? else {
        return Ok(None);
    };
    if keep {
        let ctx = "<erase>";
        let start = parse_start_sector(&plan.start_sector, ctx)?;
        let size = lun_sectors(plan.lun)?;
        if let Some(protected) =
            protected_overlap(ranges, ctx, plan.lun, start, plan.num_sectors as u64, size)?
        {
            return Ok(Some(Step::Protected(protected.to_owned())));
        }
    }
    Ok(Some(Step::Erase(plan)))
}

/// Parse an XML attribute: absent → `default`; malformed → `EdlError::Session`.
/// Defaulting a malformed value would let a corrupt XML steer a flash at
/// sector 0 or skip a real partition.
fn parse_xml_attr<T>(
    node: &roxmltree::Node<'_, '_>,
    attr: &str,
    default: T,
    context: &str,
) -> Result<T>
where
    T: std::str::FromStr,
    <T as std::str::FromStr>::Err: std::fmt::Display,
{
    match node.attribute(attr) {
        None => Ok(default),
        Some(raw) => raw
            .trim()
            .parse::<T>()
            .map_err(|e| EdlError::Session(format!("{context}: invalid {attr}='{raw}': {e}"))),
    }
}

/// Refuse a destructive node (`<program>`, `<erase>`, DISK `<patch>`) without
/// `physical_partition_number` or `start_sector`: defaulting to 0 would write
/// the primary GPT. Presence-only; the value is validated by
/// [`parse_start_sector`].
fn require_destructive_coords(node: &roxmltree::Node<'_, '_>, context: &str) -> Result<()> {
    for attr in ["physical_partition_number", "start_sector"] {
        if node.attribute(attr).is_none() {
            return Err(EdlError::Session(format!(
                "{context}: missing required {attr} on a destructive node"
            )));
        }
    }
    Ok(())
}

/// Bound one destructive rawprogram node against the target LUN's capacity.
///
/// `num_partition_sectors` is untrusted, and qdl zero-pads a short image up to
/// it, so an inflated count zeroes whatever follows. The XML may be rewriting
/// the GPT, so the disk size is the only bound that stays valid. Both an
/// absolute and a `NUM_DISK_SECTORS-N[.]` start are resolved against the size
/// and checked end to end.
fn ensure_node_within_lun(
    ctx: &str,
    lun: u8,
    start_sector: &str,
    num_sectors: usize,
    lun_sectors: u64,
) -> Result<()> {
    let start = parse_start_sector(start_sector, ctx)?;
    let num = u64::try_from(num_sectors)
        .map_err(|_| EdlError::Session(format!("{ctx}: num_partition_sectors exceeds u64")))?;
    if num > lun_sectors {
        return Err(EdlError::Session(format!(
            "{ctx}: {num} sectors requested but LUN {lun} holds only {lun_sectors}"
        )));
    }
    ensure_range_within_lun(ctx, lun, start, num, lun_sectors)
}

fn ensure_range_within_lun(
    ctx: &str,
    lun: u8,
    start: StartSector,
    num: u64,
    lun_sectors: u64,
) -> Result<()> {
    let first = resolve_start(ctx, lun, start, lun_sectors)?;
    let end = first.checked_add(num).ok_or_else(|| {
        EdlError::Session(format!(
            "{ctx}: start_sector {first} + {num} sectors overflows u64"
        ))
    })?;
    if end > lun_sectors {
        return Err(EdlError::Session(format!(
            "{ctx}: sectors {first}..{end} run past the end of LUN {lun} ({lun_sectors} sectors)"
        )));
    }
    Ok(())
}

impl EdlSession {
    /// Memoised [`Self::physical_lun_sector_count_for_guard`] for the rawprogram
    /// bounds check; probed once per LUN. A failed read is an error and is not
    /// cached. `Ok(None)` (no readable GPT header) skips the LUN-size bound
    /// (expressions then cannot be resolved either): a blank or corrupted
    /// device is when EDL flashing is the only way back.
    fn lun_sector_count_for_guard(&mut self, lun: u8) -> Result<Option<u64>> {
        if let Some(cached) = self.lun_sectors.get(&lun) {
            return Ok(*cached);
        }
        let probed = self.physical_lun_sector_count_for_guard(lun)?;
        self.lun_sectors.insert(lun, probed);
        Ok(probed)
    }

    /// Apply [`ensure_node_within_lun`] when the LUN capacity is knowable.
    fn guard_node_within_lun(
        &mut self,
        ctx: &str,
        lun: u8,
        start_sector: &str,
        num_sectors: usize,
    ) -> Result<()> {
        parse_start_sector(start_sector, ctx)?;
        match self.lun_sector_count_for_guard(lun)? {
            Some(total) => ensure_node_within_lun(ctx, lun, start_sector, num_sectors, total),
            None => Ok(()),
        }
    }

    /// Erased on wipe=true. frp is intentionally not erased.
    const WIPE_ERASE_BASES: &'static [&'static str] = &["userdata", "metadata"];

    /// Skipped on wipe=false.
    const KEEP_DATA_SKIP_BASES: &'static [&'static str] = &["userdata", "metadata"];

    /// Match `label` against bases, with or without `_a`/`_b` suffix.
    fn label_matches_base(label: &str, bases: &[&str]) -> bool {
        let l = label.to_ascii_lowercase();
        bases
            .iter()
            .any(|b| l == *b || l.starts_with(&format!("{b}_")))
    }

    fn wipe_labels(label: &str) -> bool {
        Self::label_matches_base(label, Self::WIPE_ERASE_BASES)
    }

    fn keep_data_skip_labels(label: &str) -> bool {
        Self::label_matches_base(label, Self::KEEP_DATA_SKIP_BASES)
    }

    fn is_split_super_image(filename: &str) -> bool {
        Path::new(filename).file_name().is_some_and(|name| {
            let name = name.to_string_lossy().to_ascii_lowercase();
            name.starts_with("super_") && name.ends_with(".img")
        })
    }

    /// Require every referenced split-super image before any device mutation.
    fn check_super_images(program_xmls: &[Source<'_>]) -> Result<()> {
        for (xml_path, doc) in program_xmls {
            let xml_dir = xml_path.parent().unwrap_or(Path::new("."));

            for node in doc
                .descendants()
                .filter(|node| node.tag_name().name().eq_ignore_ascii_case("program"))
            {
                let filename = node.attribute("filename").unwrap_or("").trim();
                if filename.is_empty() || !Self::is_split_super_image(filename) {
                    continue;
                }

                let label = node.attribute("label").unwrap_or("").trim();
                let ctx = format!("{} <program label={label}>", xml_path.display());
                let num_sectors: usize =
                    parse_xml_attr(&node, "num_partition_sectors", 0usize, &ctx)?;
                if num_sectors == 0 {
                    continue;
                }

                let image_path =
                    ltbox_core::safe_path::safe_join(xml_dir, filename).map_err(|e| {
                        EdlError::Session(format!(
                            "invalid split-super image reference `{filename}` in {}: {e}",
                            xml_path.display()
                        ))
                    })?;
                if !image_path.exists() {
                    return Err(EdlError::Session(format!(
                        "required split-super image is missing: {} (referenced by {})",
                        image_path.display(),
                        xml_path.display()
                    )));
                }
            }
        }
        Ok(())
    }

    /// Apply the keep-data or wipe policy to the selected XML files.
    pub fn flash_rawprogram_with_wipe(
        &mut self,
        program_xmls: &[PathBuf],
        patch_xmls: &[PathBuf],
        wipe: bool,
    ) -> Result<()> {
        let mode = if wipe {
            RawprogramMode::Wipe
        } else {
            RawprogramMode::KeepData
        };
        self.flash_rawprogram_sources(
            &RawprogramXml::read_all(program_xmls)?,
            patch_xmls,
            mode,
            None,
            || {},
        )
    }

    /// Apply the stock script verbatim, with no keep-data skip or pre-erase.
    pub fn flash_rawprogram_verbatim(
        &mut self,
        program_xmls: &[PathBuf],
        patch_xmls: &[PathBuf],
    ) -> Result<()> {
        self.flash_rawprogram_sources(
            &RawprogramXml::read_all(program_xmls)?,
            patch_xmls,
            RawprogramMode::Verbatim,
            None,
            || {},
        )
    }

    /// Finish all preflight checks before issuing a destructive command. Notify
    /// the caller once, immediately before the first attempted mutation, even
    /// if that command times out or receives a NAK.
    /// When supplied, `verified_abl` is the complete firmware image already
    /// validated against the selected `abl_a` entries. Transfer those bytes
    /// directly so a later file replacement cannot change the boot policy.
    pub fn flash_rawprogram_sources(
        &mut self,
        program_xmls: &[RawprogramXml],
        patch_xmls: &[PathBuf],
        mode: RawprogramMode,
        verified_abl: Option<&[u8]>,
        on_first_write: impl FnOnce(),
    ) -> Result<()> {
        let sector_size = self.dev.fh_config().storage_sector_size as u64;
        let patch_plans = patch_xmls
            .iter()
            .map(|path| plan_patch_xml(path, sector_size))
            .collect::<Result<Vec<_>>>()?;
        let docs = documents(program_xmls)?;
        // Wipe pre-erases and keep-data ranges also use placeholder programs.
        for (path, doc) in &docs {
            for node in doc.descendants() {
                let kind = node.tag_name().name();
                if kind.eq_ignore_ascii_case("program") || kind.eq_ignore_ascii_case("erase") {
                    check_sector_size(&node, path, sector_size)?;
                }
            }
        }
        Self::check_super_images(&docs)?;
        let keep = mode == RawprogramMode::KeepData;
        let ranges = if keep {
            collect_protected_ranges(&docs)?
        } else {
            Vec::new()
        };
        for patch in patch_plans.iter().flatten() {
            let size = self.lun_sector_count_for_guard(patch.lun)?;
            patch.check(&ranges, sector_size, keep, size)?;
        }
        let wipe_plan = if mode == RawprogramMode::Wipe {
            Self::wipe_plan(&docs)?
        } else {
            Vec::new()
        };
        for entry in &wipe_plan {
            let ctx = format!("<program label={}> pre-erase", entry.label);
            self.guard_node_within_lun(&ctx, entry.lun, &entry.start_sector, entry.num_sectors)?;
        }

        let mut programs = Vec::new();
        let mut total = 0u64;
        for (path, doc) in docs {
            let steps = self.plan_steps(path, &doc, mode, &ranges, verified_abl, &mut total)?;
            programs.push((path, steps));
        }

        register_flash_bytes(total);
        let mut first = Some(on_first_write);
        let mut start = || {
            if let Some(notify) = first.take() {
                notify();
            }
        };
        match mode {
            RawprogramMode::Wipe => live_tr!("Flash", "log_flash_wipe_enabled"),
            RawprogramMode::KeepData => live_tr!("Flash", "log_flash_wipe_disabled"),
            RawprogramMode::Verbatim => {}
        }
        for entry in wipe_plan {
            ltbox_core::live!("{}", entry.log_line());
            start();
            send_firehose_erase(
                &mut self.dev,
                entry.num_sectors,
                entry.lun,
                &entry.start_sector,
            )
            .map_err(|e| EdlError::Session(format!("Erase {} failed: {e}", entry.label)))?;
        }
        for (path, steps) in programs {
            live_tr!("EDL", "log_edl_flash_cmd", path = path.display());
            for step in steps {
                match step {
                    Step::Protected(label) => {
                        live_tr!("EDL", "log_edl_skip_keep_data", label = label)
                    }
                    Step::Program(plan) => self.flash_program_node(plan, &mut start)?,
                    Step::Erase(plan) => self.erase_program_node(plan, &mut start)?,
                }
            }
        }
        for (path, plans) in patch_xmls.iter().zip(&patch_plans) {
            let display_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            live_tr!("EDL", "log_edl_patch_xml_cmd", path = display_name);
            self.apply_patch_plans(plans, &mut start)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn collect_wipe_erase_plan(paths: &[PathBuf]) -> Result<Vec<WipeErasePlanEntry>> {
        Self::wipe_plan(&documents(&RawprogramXml::read_all(paths)?)?)
    }

    fn wipe_plan(program_xmls: &[Source<'_>]) -> Result<Vec<WipeErasePlanEntry>> {
        let mut plan = Vec::new();
        for (xml_path, doc) in program_xmls {
            for node in doc.descendants() {
                if !node.tag_name().name().eq_ignore_ascii_case("program") {
                    continue;
                }
                let label = node.attribute("label").unwrap_or("").trim();
                if !Self::wipe_labels(label) {
                    continue;
                }
                let ctx = format!("{} <program label={label}>", xml_path.display());
                let num_sectors: usize =
                    parse_xml_attr(&node, "num_partition_sectors", 0usize, &ctx)?;
                if num_sectors == 0 {
                    continue;
                }
                // A missing LUN or start would default to LUN 0 / LBA 0 (primary GPT).
                require_destructive_coords(&node, &ctx)?;
                let lun: u8 = parse_xml_attr(&node, "physical_partition_number", 0u8, &ctx)?;
                let start_sector = node.attribute("start_sector").unwrap_or("0");
                parse_start_sector(start_sector, &ctx)?;
                plan.push(WipeErasePlanEntry {
                    label: label.to_string(),
                    lun,
                    start_sector: start_sector.to_string(),
                    num_sectors,
                });
            }
        }
        Ok(plan)
    }

    fn plan_steps<'a>(
        &mut self,
        path: &Path,
        doc: &roxmltree::Document<'_>,
        mode: RawprogramMode,
        ranges: &[ProtectedRange],
        verified_abl: Option<&'a [u8]>,
        total: &mut u64,
    ) -> Result<Vec<Step<'a>>> {
        let dir = path.parent().unwrap_or(Path::new("."));
        let sector_size = self.dev.fh_config().storage_sector_size;
        let keep = mode == RawprogramMode::KeepData;
        let mut steps = Vec::new();
        for node in doc.descendants() {
            let kind = node.tag_name().name();
            if kind.eq_ignore_ascii_case("program") {
                let label = node.attribute("label").unwrap_or("").trim();
                if keep && Self::keep_data_skip_labels(label) {
                    steps.push(Step::Protected(label.to_owned()));
                    continue;
                }
                let plan = plan_program_node(&node, dir, sector_size as u64, verified_abl)?;
                if let ProgramNodePlan::Write(write) = &plan {
                    write.check_image_format(path)?;
                    let ctx = format!("{} <program label={label}>", path.display());
                    if keep {
                        let start = parse_start_sector(&write.start_sector, &ctx)?;
                        let size = self.lun_sector_count_for_guard(write.lun)?;
                        if let Some(protected) = protected_overlap(
                            ranges,
                            &ctx,
                            write.lun,
                            start,
                            write.num_sectors as u64,
                            size,
                        )? {
                            return Err(EdlError::Session(format!(
                                "{ctx}: LUN {} write at sector {} overlaps protected {protected}",
                                write.lun, write.start_sector
                            )));
                        }
                    }
                    self.guard_node_within_lun(
                        &ctx,
                        write.lun,
                        &write.start_sector,
                        write.num_sectors,
                    )?;
                    *total = total
                        .saturating_add(padded_transfer_bytes(write.num_sectors, sector_size)?);
                }
                steps.push(Step::Program(plan));
            } else if kind.eq_ignore_ascii_case("erase")
                && let Some(step) = plan_erase_step(&node, keep, ranges, |lun| {
                    self.lun_sector_count_for_guard(lun)
                })?
            {
                if let Step::Erase(plan) = &step {
                    let ctx = format!("{} <erase>", path.display());
                    self.guard_node_within_lun(
                        &ctx,
                        plan.lun,
                        &plan.start_sector,
                        plan.num_sectors,
                    )?;
                }
                steps.push(step);
            }
        }
        Ok(steps)
    }

    fn flash_program_node(
        &mut self,
        plan: ProgramNodePlan<'_>,
        start: &mut impl FnMut(),
    ) -> Result<()> {
        let write = match plan {
            ProgramNodePlan::Skip => return Ok(()),
            ProgramNodePlan::MissingImage { label, image_path } => {
                live_tr!(
                    "EDL",
                    "log_edl_skip_image_missing",
                    label = label,
                    path = image_path.display()
                );
                return Ok(());
            }
            ProgramNodePlan::Write(write) => write,
        };
        let ProgramWrite {
            label,
            image_path,
            source,
            lun,
            slot,
            start_sector,
            num_sectors,
        } = write;
        let source_len = match &source {
            ProgramSource::VerifiedAbl(bytes) => bytes.len() as u64,
            ProgramSource::File {
                file_len,
                byte_offset,
            } => file_len - byte_offset,
        };
        let mut input: Box<dyn std::io::Read + '_> = match source {
            ProgramSource::VerifiedAbl(bytes) => Box::new(bytes),
            ProgramSource::File {
                file_len,
                byte_offset,
            } => {
                let mut file = std::fs::File::open(&image_path)?;
                let meta = file.metadata()?;
                if !meta.is_file() || meta.len() != file_len {
                    return Err(EdlError::Session(format!(
                        "Image changed after preflight: {}",
                        image_path.display()
                    )));
                }
                super::refuse_sparse_image(&mut file, file_len, &label, &image_path)?;
                if byte_offset > 0 {
                    file.seek(SeekFrom::Start(byte_offset))?;
                }
                Box::new(file)
            }
        };

        live_tr!(
            "EDL",
            "log_edl_flash_program_cmd",
            label = label,
            image = image_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(""),
            lun = lun,
            start = start_sector,
            sectors = num_sectors
        );

        let transfer_bytes =
            padded_transfer_bytes(num_sectors, self.dev.fh_config().storage_sector_size)?;
        begin_partition_progress(&label, transfer_bytes, false);
        let mut last_percent: Option<u8> = None;
        qdl::firehose_program_storage_planned(
            &mut self.dev,
            &mut input,
            Some(source_len),
            &label,
            num_sectors,
            slot,
            lun,
            &start_sector,
            |completed, total| update_flash_progress(&mut last_percent, &label, completed, total),
            start,
        )
        .map_err(|e| EdlError::Session(format!("Program {label} failed: {e}")))?;
        Ok(())
    }

    fn erase_program_node(&mut self, plan: EraseNodePlan, start: &mut impl FnMut()) -> Result<()> {
        let EraseNodePlan {
            lun,
            start_sector,
            num_sectors,
            efisp,
        } = plan;
        // Named EFISP erases are zero-programmed (see `erase_partition_at`).
        if efisp {
            return self.erase_partition_at_with_start(
                "efisp",
                lun,
                &start_sector,
                num_sectors,
                start,
            );
        }

        live_tr!(
            "EDL",
            "log_edl_erase_lun_cmd",
            lun = lun,
            start = start_sector,
            sectors = num_sectors
        );
        start();
        send_firehose_erase(&mut self.dev, num_sectors, lun, &start_sector)
            .map_err(|e| EdlError::Session(format!("Erase failed: {e}")))?;
        Ok(())
    }

    fn apply_patch_plans(
        &mut self,
        plans: &[PatchNodePlan],
        start: &mut impl FnMut(),
    ) -> Result<()> {
        for PatchNodePlan {
            byte_off,
            slot,
            lun,
            size,
            start_sector,
            value,
            ..
        } in plans
        {
            live_debug_tr!(
                "EDL",
                "log_edl_patch_lun_cmd",
                lun = lun,
                start = start_sector,
                offset = byte_off,
                bytes = size,
                value = value
            );
            start();
            qdl::firehose_patch(
                &mut self.dev,
                *byte_off,
                *slot,
                *lun,
                *size,
                start_sector,
                value,
            )
            .map_err(|e| EdlError::Session(format!("Patch failed: {e}")))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edl::test_support::*;

    #[test]
    fn protected_sector_overlap_is_checked_and_half_open() {
        assert!(ranges_overlap(10, 10, 15, 2).unwrap());
        assert!(ranges_overlap(10, 10, 0, 30).unwrap());
        assert!(!ranges_overlap(10, 10, 20, 5).unwrap());
        assert!(!ranges_overlap(10, 0, 5, 10).unwrap());
        assert!(ranges_overlap(u64::MAX, 1, 0, 1).is_err());
        assert!(ranges_overlap(0, 1, u64::MAX, 1).is_err());
    }

    #[test]
    fn unlabeled_erase_respects_keep_data_across_xmls() {
        let fw = crate::edl::test_support::TempFirmwareDir::new();
        fw.write("rawprogram0.xml", r#"<data><program label="userdata" physical_partition_number="0" start_sector="100" num_partition_sectors="20"/></data>"#);
        let xmls = RawprogramXml::read_all(&[fw.path().join("rawprogram0.xml")]).unwrap();
        let ranges = collect_protected_ranges(&documents(&xmls).unwrap()).unwrap();
        let doc = ltbox_core::xml::parse(r#"<data><erase physical_partition_number="0" start_sector="90" num_partition_sectors="40"/><erase physical_partition_number="1" start_sector="90" num_partition_sectors="40"/><erase physical_partition_number="0" start_sector="NUM_DISK_SECTORS-1." num_partition_sectors="40"/></data>"#).unwrap();
        let nodes: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("erase"))
            .collect();
        assert!(
            matches!(plan_erase_step(&nodes[0], true, &ranges, |_| Ok(Some(1024))).unwrap(),
            Some(Step::Protected(label)) if label=="userdata")
        );
        for (i, keep) in [(0, false), (1, true), (2, true)] {
            assert!(matches!(
                plan_erase_step(&nodes[i], keep, &ranges, |_| Ok(Some(1024))).unwrap(),
                Some(Step::Erase(_))
            ));
        }
    }

    #[test]
    fn require_destructive_coords_demands_lun_and_start_sector() {
        // Both present (start_sector may be a formula string) → accepted.
        let ok = ltbox_core::xml::parse(
            r#"<data><program physical_partition_number="0" start_sector="NUM_DISK_SECTORS-33."/></data>"#,
        )
        .unwrap();
        assert!(require_destructive_coords(&first_node(&ok, "program"), "<program>").is_ok());

        // Missing start_sector → rejected (would default to sector 0 = GPT).
        let no_start =
            ltbox_core::xml::parse(r#"<data><program physical_partition_number="2"/></data>"#)
                .unwrap();
        assert!(
            require_destructive_coords(&first_node(&no_start, "program"), "<program>").is_err()
        );

        // Missing physical_partition_number → rejected (would default to LUN 0).
        let no_lun = ltbox_core::xml::parse(r#"<data><erase start_sector="34"/></data>"#).unwrap();
        assert!(require_destructive_coords(&first_node(&no_lun, "erase"), "<erase>").is_err());
    }

    #[test]
    fn program_plan_resolves_writes_placeholders_and_missing_images() {
        let fw = TempFirmwareDir::new();
        fw.write_bytes("boot.img", &[0u8; 4096]);
        let doc = ltbox_core::xml::parse(
            r#"<data>
                <program label="boot_a" filename="boot.img" num_partition_sectors="8"
                         physical_partition_number="4" start_sector="100" slot="1"
                         file_sector_offset="2"/>
                <program label="PrimaryGPT" filename="" num_partition_sectors="6"
                         physical_partition_number="0" start_sector="0"/>
                <program label="dtbo_a" filename="dtbo.img" num_partition_sectors="8"
                         physical_partition_number="4" start_sector="200"/>
            </data>"#,
        )
        .unwrap();
        let nodes: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("program"))
            .collect();

        assert_eq!(
            plan_program_node(&nodes[0], fw.path(), 512, None).unwrap(),
            ProgramNodePlan::Write(ProgramWrite {
                label: "boot_a".into(),
                image_path: fw.path().join("boot.img"),
                lun: 4,
                slot: 1,
                start_sector: "100".into(),
                num_sectors: 8,
                source: ProgramSource::File {
                    file_len: 4096,
                    byte_offset: 1024
                },
            })
        );
        assert_eq!(
            plan_program_node(&nodes[1], fw.path(), 512, None).unwrap(),
            ProgramNodePlan::Skip
        );
        assert_eq!(
            plan_program_node(&nodes[2], fw.path(), 512, None).unwrap(),
            ProgramNodePlan::MissingImage {
                label: "dtbo_a".into(),
                image_path: fw.path().join("dtbo.img"),
            }
        );
    }

    #[test]
    fn program_plan_rejects_bad_geometry_before_any_transfer() {
        let fw = TempFirmwareDir::new();
        fw.write_bytes("boot.img", &[0u8; 1024]);
        for node_xml in [
            // Missing start_sector would steer the write at the primary GPT.
            r#"<program label="boot_a" filename="boot.img" num_partition_sectors="2"
                        physical_partition_number="4"/>"#,
            // Offset at or past the end of the image.
            r#"<program label="boot_a" filename="boot.img" num_partition_sectors="2"
                        physical_partition_number="4" start_sector="0"
                        file_sector_offset="2"/>"#,
            // Offset multiply overflows u64.
            r#"<program label="boot_a" filename="boot.img" num_partition_sectors="2"
                        physical_partition_number="4" start_sector="0"
                        file_sector_offset="18446744073709551615"/>"#,
        ] {
            let xml = format!("<data>{node_xml}</data>");
            let doc = ltbox_core::xml::parse(&xml).unwrap();
            assert!(
                plan_program_node(&first_node(&doc, "program"), fw.path(), 512, None).is_err(),
                "{node_xml}"
            );
        }
    }

    #[test]
    fn erase_plan_keeps_coordinates_and_flags_efisp() {
        let doc = ltbox_core::xml::parse(
            r#"<data>
                <erase label="efisp" num_partition_sectors="16"
                       physical_partition_number="4" start_sector="NUM_DISK_SECTORS-16."/>
                <erase num_partition_sectors="0" physical_partition_number="0" start_sector="0"/>
                <erase num_partition_sectors="8" start_sector="0"/>
            </data>"#,
        )
        .unwrap();
        let nodes: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("erase"))
            .collect();
        assert_eq!(
            plan_erase_node(&nodes[0]).unwrap(),
            Some(EraseNodePlan {
                lun: 4,
                start_sector: "NUM_DISK_SECTORS-16.".into(),
                num_sectors: 16,
                efisp: true,
            })
        );
        assert_eq!(plan_erase_node(&nodes[1]).unwrap(), None);
        assert!(plan_erase_node(&nodes[2]).is_err());
    }

    #[test]
    fn node_within_lun_accepts_a_write_that_fits() {
        assert!(ensure_node_within_lun("<program>", 0, "34", 100, 1024).is_ok());
        // Exactly filling the disk is legal.
        assert!(ensure_node_within_lun("<program>", 0, "0", 1024, 1024).is_ok());
    }

    #[test]
    fn node_within_lun_rejects_a_count_larger_than_the_disk() {
        let err = ensure_node_within_lun("<program>", 4, "0", 2048, 1024).unwrap_err();
        assert!(
            err.to_string().contains("LUN 4 holds only 1024"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn node_within_lun_rejects_a_write_running_past_the_end() {
        let err = ensure_node_within_lun("<program>", 0, "1000", 100, 1024).unwrap_err();
        assert!(
            err.to_string().contains("run past the end"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn node_within_lun_rejects_start_plus_count_overflow() {
        let err =
            ensure_node_within_lun("<program>", 0, &u64::MAX.to_string(), 8, u64::MAX).unwrap_err();
        assert!(
            err.to_string().contains("overflows u64"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn node_within_lun_still_bounds_the_count_for_a_device_side_expression() {
        // `NUM_DISK_SECTORS-33.` is resolved by the programmer, not here, so
        // only the sector count can be checked — but it still must be.
        assert!(ensure_node_within_lun("<erase>", 0, "NUM_DISK_SECTORS-33.", 33, 1024).is_ok());
        assert!(ensure_node_within_lun("<erase>", 0, "NUM_DISK_SECTORS-33.", 4096, 1024).is_err());
    }

    #[test]
    fn wipe_erase_plan_keeps_xml_order_and_log_geometry() {
        let rawprogram = TempXml::new(
            r#"
            <data>
              <program label="metadata" physical_partition_number="0" start_sector="8192" num_partition_sectors="2048" />
              <program label="super" physical_partition_number="0" start_sector="16384" num_partition_sectors="4096" />
              <program label="frp" physical_partition_number="1" start_sector="24576" num_partition_sectors="128" />
              <program label="userdata_a" physical_partition_number="2" start_sector="32768" num_partition_sectors="0" />
              <program label="userdata_b" physical_partition_number="3" start_sector="65536" num_partition_sectors="8192" />
            </data>
            "#,
        );

        let plan = EdlSession::collect_wipe_erase_plan(&[rawprogram.path()])
            .expect("collect wipe erase plan");

        assert_eq!(
            plan.iter()
                .map(|entry| entry.label.as_str())
                .collect::<Vec<_>>(),
            ["metadata", "userdata_b"]
        );
        assert!(
            !plan.iter().any(|entry| entry.label == "frp"),
            "frp must not be pre-erased"
        );
        // Render without mutating the process-global GUI translator.
        let template = "Erase {label}: LUN {lun}, sector {start}, {sectors} sectors";
        assert_eq!(
            plan[0].log_line_with_template(template),
            "[EDL] Erase metadata: LUN 0, sector 8192, 2048 sectors"
        );
        assert_eq!(
            plan[1].log_line_with_template(template),
            "[EDL] Erase userdata_b: LUN 3, sector 65536, 8192 sectors"
        );
    }

    #[test]
    fn wipe_erase_plan_rejects_missing_destructive_coords() {
        // Missing start_sector would otherwise default to LBA 0 (primary GPT).
        let missing_start = TempXml::new(
            r#"
            <data>
              <program label="metadata" physical_partition_number="0" num_partition_sectors="2048" />
            </data>
            "#,
        );
        let err = EdlSession::collect_wipe_erase_plan(&[missing_start.path()])
            .expect_err("missing start_sector must fail");
        assert!(
            err.to_string().contains("start_sector"),
            "unexpected error: {err}"
        );

        // Missing physical_partition_number would otherwise default to LUN 0.
        let missing_lun = TempXml::new(
            r#"
            <data>
              <program label="userdata" start_sector="24576" num_partition_sectors="128" />
            </data>
            "#,
        );
        let err = EdlSession::collect_wipe_erase_plan(&[missing_lun.path()])
            .expect_err("missing physical_partition_number must fail");
        assert!(
            err.to_string().contains("physical_partition_number"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rawprogram_super_image_preflight_rejects_missing_image() {
        let fw = TempFirmwareDir::new();
        fw.write(
            "rawprogram0.xml",
            r#"<data><program label="super" filename="images/SUPER_1.IMG" num_partition_sectors="1" /></data>"#,
        );

        let rawprogram = fw.path().join("rawprogram0.xml");
        let err = EdlSession::check_super_images(
            &documents(&RawprogramXml::read_all(&[rawprogram]).unwrap()).unwrap(),
        )
        .expect_err("missing split-super image must fail preflight");

        assert!(matches!(err, EdlError::Session(_)));
        let message = err.to_string();
        assert!(
            message.contains("SUPER_1.IMG"),
            "unexpected error: {message}"
        );
        assert!(
            message.contains("rawprogram0.xml"),
            "unexpected error: {message}"
        );
    }

    #[test]
    fn rawprogram_super_image_preflight_allows_present_and_optional_missing_images() {
        let fw = TempFirmwareDir::new();
        let image_dir = fw.path().join("images");
        std::fs::create_dir_all(&image_dir).expect("create split-super image directory");
        std::fs::write(image_dir.join("SuPeR_2.ImG"), b"super").expect("write split-super image");
        fw.write(
            "rawprogram0.xml",
            r#"
            <data>
              <program label="super" filename="images/SuPeR_2.ImG" num_partition_sectors="1" />
              <program label="boot" filename="boot.img" num_partition_sectors="1" />
              <program label="super" filename="super.img" num_partition_sectors="1" />
              <program label="super" filename="super_ignored.img" num_partition_sectors="0" />
              <program label="placeholder" filename="" num_partition_sectors="1" />
            </data>
            "#,
        );

        let rawprogram = fw.path().join("rawprogram0.xml");
        EdlSession::check_super_images(
            &documents(&RawprogramXml::read_all(&[rawprogram]).unwrap()).unwrap(),
        )
        .expect("present split-super and optional missing images should pass preflight");
    }

    fn start_err(raw: &str) -> String {
        parse_start_sector(raw, "<test>").unwrap_err().to_string()
    }

    #[test]
    fn parse_start_sector_accepts_only_digits_and_disk_end_expressions() {
        use StartSector::{Abs, FromEnd};
        let ok = |raw| parse_start_sector(raw, "<test>").unwrap();
        assert_eq!(ok("0"), Abs(0));
        assert_eq!(ok(" 34 "), Abs(34));
        assert_eq!(ok("18446744073709551615"), Abs(u64::MAX));
        assert_eq!(ok("NUM_DISK_SECTORS-33."), FromEnd(33));
        assert_eq!(ok("NUM_DISK_SECTORS-33"), FromEnd(33));
        for bad in [
            r#"0" num_partition_sectors="9"#,
            "NUM_DISK_SECTORS-x.",
            "NUM_DISK_SECTORS-",
            "NUM_DISK_SECTORS-.",
            "NUM_DISK_SECTORS-33..",
            "NUM_DISK_SECTORS+33.",
            "NUM_DISK_SECTORS - 33.",
            "num_disk_sectors-33.",
            "-5",
            "1e3",
            "+5",
            "0x10",
            "1 2",
            "5&amp;",
            "<5",
            "",
            "   ",
            "18446744073709551616",
            "NUM_DISK_SECTORS-18446744073709551616.",
        ] {
            assert!(
                start_err(bad).contains("<test>: invalid start_sector"),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn expression_start_is_bounded_against_a_known_lun_size() {
        // 1024 - 124 = 900; 900 + 200 runs past the end.
        let err =
            ensure_node_within_lun("<erase>", 0, "NUM_DISK_SECTORS-124.", 200, 1024).unwrap_err();
        assert!(err.to_string().contains("run past the end"), "{err}");
        assert!(ensure_node_within_lun("<erase>", 0, "NUM_DISK_SECTORS-5.", 5, 1024).is_ok());
        assert!(ensure_node_within_lun("<erase>", 0, "NUM_DISK_SECTORS-5.", 6, 1024).is_err());
        let err =
            ensure_node_within_lun("<erase>", 0, "NUM_DISK_SECTORS-2000.", 1, 1024).unwrap_err();
        assert!(
            err.to_string().contains("before the start of LUN 0"),
            "{err}"
        );
        assert!(ensure_node_within_lun("<erase>", 0, r#"1" x="2"#, 1, 1024).is_err());
    }

    fn userdata_ranges(start: &str) -> Vec<ProtectedRange> {
        let fw = TempFirmwareDir::new();
        fw.write(
            "rawprogram0.xml",
            &format!(
                r#"<data><program label="userdata" physical_partition_number="0" start_sector="{start}" num_partition_sectors="100"/></data>"#
            ),
        );
        let xmls = RawprogramXml::read_all(&[fw.path().join("rawprogram0.xml")]).unwrap();
        collect_protected_ranges(&documents(&xmls).unwrap()).unwrap()
    }

    fn erase_node_xml(start: &str, num: usize) -> String {
        format!(
            r#"<data><erase physical_partition_number="0" start_sector="{start}" num_partition_sectors="{num}"/></data>"#
        )
    }

    fn erase_step(
        ranges: &[ProtectedRange],
        start: &str,
        num: usize,
        size: Option<u64>,
    ) -> Result<Option<Step<'static>>> {
        let xml = erase_node_xml(start, num);
        let doc = ltbox_core::xml::parse(&xml).unwrap();
        plan_erase_step(&first_node(&doc, "erase"), true, ranges, |_| Ok(size))
    }

    #[test]
    fn keep_data_resolves_disk_end_erase_against_protected_userdata() {
        // userdata = 900..1000 on a 1024-sector LUN.
        let ranges = userdata_ranges("900");
        // NUM_DISK_SECTORS-124. = 900: the audit's G1-02 case.
        assert!(matches!(
            erase_step(&ranges, "NUM_DISK_SECTORS-124.", 50, Some(1024)).unwrap(),
            Some(Step::Protected(label)) if label == "userdata"
        ));
        assert_eq!(
            protected_overlap(
                &ranges,
                "<program>",
                0,
                StartSector::FromEnd(124),
                200,
                Some(1024)
            )
            .unwrap(),
            Some("userdata")
        );
        // The backup-GPT tail does not touch userdata.
        assert!(matches!(
            erase_step(&ranges, "NUM_DISK_SECTORS-5.", 5, Some(1024)).unwrap(),
            Some(Step::Erase(_))
        ));
    }

    #[test]
    fn keep_data_resolves_a_protected_range_written_as_an_expression() {
        // NUM_DISK_SECTORS-124. = 900 on 1024 sectors: 900..1000.
        let ranges = userdata_ranges("NUM_DISK_SECTORS-124.");
        assert_eq!(ranges[0].start, StartSector::FromEnd(124));
        assert!(matches!(
            erase_step(&ranges, "950", 10, Some(1024)).unwrap(),
            Some(Step::Protected(_))
        ));
        assert!(matches!(
            erase_step(&ranges, "100", 10, Some(1024)).unwrap(),
            Some(Step::Erase(_))
        ));
        // Unknown size: neither side can be resolved, so fail closed.
        let err = erase_step(&ranges, "100", 10, None).unwrap_err();
        assert!(
            err.to_string().contains("keep-data cannot be verified"),
            "{err}"
        );
    }

    #[test]
    fn keep_data_fails_closed_for_an_expression_on_an_unknown_size_lun() {
        let ranges = userdata_ranges("900");
        let err = erase_step(&ranges, "NUM_DISK_SECTORS-1.", 1, None).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("keep-data cannot be verified"), "{msg}");
        assert!(msg.contains("wipe mode"), "{msg}");
        // Absolute starts need no size; another LUN has no protected range.
        assert!(matches!(
            erase_step(&ranges, "100", 10, None).unwrap(),
            Some(Step::Erase(_))
        ));
        assert_eq!(
            protected_overlap(&ranges, "<erase>", 1, StartSector::FromEnd(1), 1, None).unwrap(),
            None
        );
    }

    #[test]
    fn protected_ranges_reject_an_unrecognised_start_sector() {
        let fw = TempFirmwareDir::new();
        fw.write(
            "rawprogram0.xml",
            r#"<data><program label="userdata" physical_partition_number="0" start_sector="NUM_DISK_SECTORS-x." num_partition_sectors="100"/></data>"#,
        );
        let xmls = RawprogramXml::read_all(&[fw.path().join("rawprogram0.xml")]).unwrap();
        assert!(collect_protected_ranges(&documents(&xmls).unwrap()).is_err());
    }

    #[test]
    fn planning_rejects_an_unrecognised_start_sector_on_every_destructive_node() {
        let xml = erase_node_xml("1e3", 8);
        let doc = ltbox_core::xml::parse(&xml).unwrap();
        assert!(plan_erase_node(&first_node(&doc, "erase")).is_err());
        let fw = TempFirmwareDir::new();
        fw.write_bytes("boot.img", &[0u8; 512]);
        let doc = ltbox_core::xml::parse(
            r#"<data><program label="boot_a" filename="boot.img" num_partition_sectors="1" physical_partition_number="0" start_sector="-5"/></data>"#,
        )
        .unwrap();
        assert!(plan_program_node(&first_node(&doc, "program"), fw.path(), 512, None).is_err());
        fw.write(
            "patch0.xml",
            r#"<patches><patch filename="DISK" physical_partition_number="0" start_sector="NUM_DISK_SECTORS-x." byte_offset="0" size_in_bytes="8" value="1"/></patches>"#,
        );
        assert!(plan_patch_xml(&fw.path().join("patch0.xml"), 512).is_err());
        let wipe = TempXml::new(
            r#"<data><program label="metadata" physical_partition_number="0" start_sector="1e3" num_partition_sectors="8"/></data>"#,
        );
        assert!(EdlSession::collect_wipe_erase_plan(&[wipe.path()]).is_err());
    }

    fn patch_plan(start: &str, byte_off: u64, size: u64) -> PatchNodePlan {
        PatchNodePlan {
            byte_off,
            slot: 0,
            lun: 0,
            size,
            start_sector: start.into(),
            start: parse_start_sector(start, "<patch>").unwrap(),
            value: "0".into(),
        }
    }

    #[test]
    fn disk_patch_is_bounded_and_checked_against_keep_data() {
        let ranges = userdata_ranges("900");
        // Backup-header patch in the last sector: inside the LUN.
        let tail = patch_plan("NUM_DISK_SECTORS-1.", 32, 8);
        assert!(tail.check(&ranges, 512, true, Some(1024)).is_ok());
        assert!(tail.check(&ranges, 512, false, None).is_ok());
        // Runs past the end of the LUN.
        let past = patch_plan("NUM_DISK_SECTORS-1.", 512, 8);
        assert!(past.check(&[], 512, false, Some(1024)).is_err());
        // Lands in userdata (900..1000).
        let inside = patch_plan("NUM_DISK_SECTORS-124.", 0, 8);
        let err = inside.check(&ranges, 512, true, Some(1024)).unwrap_err();
        assert!(
            err.to_string().contains("overlaps protected userdata"),
            "{err}"
        );
        assert!(inside.check(&[], 512, false, Some(1024)).is_ok());
        // Keep-data cannot be verified without the LUN size.
        assert!(inside.check(&ranges, 512, true, None).is_err());
        // The start as written must lie on the disk before the byte offset
        // moves it back on.
        let under = patch_plan("NUM_DISK_SECTORS-1025.", 512, 8);
        assert!(under.check(&[], 512, false, Some(1024)).is_err());
        // A size-less patch cannot be bounded, in any mode.
        let empty = patch_plan("999999", 0, 0);
        assert!(empty.check(&[], 512, false, Some(1024)).is_err());
        assert!(empty.check(&[], 512, false, None).is_err());
    }

    /// Firehose peer that answers `<read>` with a fixed sector (or a broken
    /// pipe) and records every command name.
    struct FakeLun {
        sector0: Option<Vec<u8>>,
        responses: Cursor<Vec<u8>>,
        commands: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    const ACK: &[u8] = b"<data><response value=\"ACK\" /></data>";

    impl std::io::Read for FakeLun {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.responses.read(buf)
        }
    }

    impl std::io::BufRead for FakeLun {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            let bytes = self.responses.fill_buf()?;
            if bytes.is_empty() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            Ok(bytes)
        }

        fn consume(&mut self, amount: usize) {
            self.responses.consume(amount);
        }
    }

    impl std::io::Write for FakeLun {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let xml = std::str::from_utf8(bytes).unwrap();
            let document = roxmltree::Document::parse(xml).unwrap();
            let command = document.root_element().first_element_child().unwrap();
            let name = command.tag_name().name().to_owned();
            self.commands.lock().unwrap().push(name.clone());
            let mut response = ACK.to_vec();
            if name == "read" {
                let Some(sector) = &self.sector0 else {
                    return Err(std::io::ErrorKind::BrokenPipe.into());
                };
                response.extend_from_slice(sector);
                response.extend_from_slice(ACK);
            }
            self.responses = Cursor::new(response);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl QdlReadWrite for FakeLun {}

    type Commands = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    fn fake_session(sector0: Option<Vec<u8>>) -> (EdlSession, Commands) {
        let commands = Commands::default();
        let session = EdlSession {
            dev: QdlDevice {
                rw: Box::new(FakeLun {
                    sector0,
                    responses: Cursor::new(Vec::new()),
                    commands: commands.clone(),
                }),
                fh_cfg: qdl::types::FirehoseConfiguration {
                    storage_sector_size: 512,
                    send_buffer_size: 1024,
                    backend: qdl::types::QdlBackend::Serial,
                    ..qdl::types::FirehoseConfiguration::default()
                },
                reset_on_drop: false,
            },
            lun_sectors: std::collections::BTreeMap::new(),
            exited: true,
        };
        (session, commands)
    }

    /// Sector 1 of a valid 1024-sector disk (the primary GPT header).
    fn gpt_header_sector() -> Vec<u8> {
        let mut disk = Cursor::new(vec![0u8; 512 * 1024]);
        gptman::GPT::new_from(&mut disk, 512, [0x11; 16])
            .unwrap()
            .write_into(&mut disk)
            .unwrap();
        disk.into_inner()[512..1024].to_vec()
    }

    fn plan_one_erase(session: &mut EdlSession, start: &str, num: usize) -> Result<usize> {
        let xml = erase_node_xml(start, num);
        let doc = ltbox_core::xml::parse(&xml).unwrap();
        let mut total = 0;
        session
            .plan_steps(
                Path::new("rawprogram0.xml"),
                &doc,
                RawprogramMode::Verbatim,
                &[],
                None,
                &mut total,
            )
            .map(|steps| steps.len())
    }

    #[test]
    fn transfer_rejects_same_size_sparse_replacement_before_program() {
        let fw = TempFirmwareDir::new();
        fw.write_bytes("raw.img", &[0; 1024]);
        let doc = ltbox_core::xml::parse(
            r#"<data><program label="boot" filename="raw.img" file_sector_offset="1" num_partition_sectors="1" physical_partition_number="0" start_sector="1"/></data>"#,
        )
        .unwrap();
        let (mut session, commands) = fake_session(Some(gpt_header_sector()));
        let mut steps = session
            .plan_steps(
                &fw.path().join("rawprogram0.xml"),
                &doc,
                RawprogramMode::Verbatim,
                &[],
                None,
                &mut 0,
            )
            .unwrap();
        let Step::Program(plan) = steps.pop().unwrap() else {
            panic!("expected a program step");
        };
        let mut replacement = [0; 1024];
        replacement[..4].copy_from_slice(&super::super::SPARSE_MAGIC);
        fw.write_bytes("raw.img", &replacement);
        let before = commands.lock().unwrap().len();
        let err = session
            .flash_program_node(plan, &mut || panic!("unexpected mutation"))
            .unwrap_err();
        assert!(err.to_string().contains("sparse"), "{err}");
        assert_eq!(commands.lock().unwrap().len(), before);
    }

    #[test]
    fn planning_rejects_sparse_magic_regardless_of_xml_flag() {
        let fw = TempFirmwareDir::new();
        let magic = [0x3a, 0xff, 0x26, 0xed];
        for (label, file, flag, pinned) in [
            ("metadata", "metadata.img", "", None),
            ("super", "super_1.img", r#"sparse="false""#, None),
            (
                "abl_a",
                "abl.img",
                r#"sparse="true""#,
                Some(magic.as_slice()),
            ),
        ] {
            fw.write_bytes(file, if pinned.is_some() { &[0; 4] } else { &magic });
            fw.write("rawprogram0.xml", &format!(
                r#"<data><program label="{label}" filename="{file}" {flag} num_partition_sectors="1" physical_partition_number="0" start_sector="1"/></data>"#
            ));
            let xmls = RawprogramXml::read_all(&[fw.path().join("rawprogram0.xml")]).unwrap();
            let (mut session, _) = fake_session(None);
            let err = session
                .flash_rawprogram_sources(&xmls, &[], RawprogramMode::Verbatim, pinned, || panic!())
                .unwrap_err()
                .to_string();
            for part in ["sparse", file, &format!("label={label}"), "rawprogram0.xml"] {
                assert!(err.contains(part), "{err}");
            }
        }

        fw.write_bytes("raw.img", b"raw");
        let doc = ltbox_core::xml::parse(
            r#"<data><program label="boot" filename="raw.img" sparse="true" num_partition_sectors="1" physical_partition_number="0" start_sector="1"/></data>"#,
        )
        .unwrap();
        let (mut session, _) = fake_session(Some(gpt_header_sector()));
        let steps = session
            .plan_steps(
                &fw.path().join("rawprogram0.xml"),
                &doc,
                RawprogramMode::Verbatim,
                &[],
                None,
                &mut 0,
            )
            .unwrap();
        assert!(matches!(
            steps.as_slice(),
            [Step::Program(ProgramNodePlan::Write(_))]
        ));
    }

    #[test]
    fn planning_rejects_mismatched_sector_sizes_before_writes() {
        let fw = TempFirmwareDir::new();
        fw.write_bytes("boot.img", b"boot");
        for (kind, attrs) in [
            ("program", r#"label="boot" filename="boot.img""#),
            ("program", r#"label="userdata" filename="""#),
            ("erase", ""),
            (
                "patch",
                r#"filename="DISK" byte_offset="0" size_in_bytes="4" value="1""#,
            ),
        ] {
            fw.write("plan.xml", &format!(
                r#"<data><{kind} {attrs} SECTOR_SIZE_IN_BYTES="4096" num_partition_sectors="1" physical_partition_number="0" start_sector="1"/></data>"#
            ));
            let paths = [fw.path().join("plan.xml")];
            let (programs, patches) = if kind == "patch" {
                (vec![], paths.to_vec())
            } else {
                (RawprogramXml::read_all(&paths).unwrap(), vec![])
            };
            let (mut session, _) = fake_session(None);
            let err = session
                .flash_rawprogram_sources(
                    &programs,
                    &patches,
                    RawprogramMode::Wipe,
                    None,
                    || panic!(),
                )
                .unwrap_err()
                .to_string();
            for part in [kind, "SECTOR_SIZE_IN_BYTES", "4096", "512"] {
                assert!(err.contains(part), "{err}");
            }
        }
    }

    #[test]
    fn planning_requires_disk_patch_fields() {
        let fw = TempFirmwareDir::new();
        for field in [r#"byte_offset="0""#, r#"size_in_bytes="8""#, r#"value="1""#] {
            let xml = r#"<patches><patch filename="DISK" physical_partition_number="0" start_sector="1" byte_offset="0" size_in_bytes="8" value="1"/></patches>"#;
            fw.write("patch.xml", &xml.replace(field, ""));
            let err = plan_patch_xml(&fw.path().join("patch.xml"), 512)
                .err()
                .expect("missing patch field");
            assert!(
                err.to_string().contains(field.split_once('=').unwrap().0),
                "{err}"
            );
        }
    }

    #[test]
    fn failed_lun_size_read_aborts_planning_before_any_write() {
        let (mut session, commands) = fake_session(None);
        let err = plan_one_erase(&mut session, "100", 8).unwrap_err();
        assert!(err.to_string().contains("GPT probe failed"), "{err}");
        // The error is not cached as a blank-device answer.
        assert!(session.lun_sectors.is_empty());

        let fw = TempFirmwareDir::new();
        fw.write("rawprogram0.xml", &erase_node_xml("100", 8));
        let xmls = RawprogramXml::read_all(&[fw.path().join("rawprogram0.xml")]).unwrap();
        let err = session
            .flash_rawprogram_sources(&xmls, &[], RawprogramMode::Verbatim, None, || {})
            .unwrap_err();
        assert!(err.to_string().contains("GPT probe failed"), "{err}");
        assert!(
            commands.lock().unwrap().iter().all(|name| name == "read"),
            "no destructive command may precede a LUN size failure"
        );
    }

    #[test]
    fn unreadable_gpt_header_keeps_the_blank_device_allowance() {
        let (mut session, _) = fake_session(Some(vec![0x5a; 512]));
        assert_eq!(plan_one_erase(&mut session, "100", 8).unwrap(), 1);
        assert_eq!(session.lun_sectors.get(&0), Some(&None));
        // An expression cannot be resolved without a size, but nothing is protected.
        assert_eq!(
            plan_one_erase(&mut session, "NUM_DISK_SECTORS-5.", 5).unwrap(),
            1
        );
    }

    #[test]
    fn readable_gpt_header_bounds_expression_starts_in_planning() {
        let (mut session, _) = fake_session(Some(gpt_header_sector()));
        assert_eq!(
            plan_one_erase(&mut session, "NUM_DISK_SECTORS-5.", 5).unwrap(),
            1
        );
        assert_eq!(session.lun_sectors.get(&0), Some(&Some(1024)));
        let err = plan_one_erase(&mut session, "NUM_DISK_SECTORS-124.", 200).unwrap_err();
        assert!(err.to_string().contains("run past the end"), "{err}");
    }

    #[test]
    fn send_firehose_erase_refuses_an_unvalidated_start_sector() {
        let (mut session, commands) = fake_session(None);
        for bad in [r#"0" num_partition_sectors="9"#, "-1", "1e3", ""] {
            assert!(send_firehose_erase(&mut session.dev, 1, 0, bad).is_err());
        }
        assert!(commands.lock().unwrap().is_empty());
        assert!(send_firehose_erase(&mut session.dev, 1, 0, "NUM_DISK_SECTORS-5.").is_ok());
        assert_eq!(*commands.lock().unwrap(), ["erase"]);
    }
}
