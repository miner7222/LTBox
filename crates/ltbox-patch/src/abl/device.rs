//! Detect the primary model and codename embedded in an ABL LinuxLoader.

use ltbox_core::model::{
    LAVIE_TAB_9QHD1_MODEL, SUPPORTED_MODELS, codename_for_model, model_codenames,
    model_for_codename,
};

use super::pe::PeImage;

pub(super) fn detect(pe: &PeImage) -> (Option<&'static str>, Option<&'static str>) {
    let model = best_model(&pe.data);
    let codename = best_codename(&pe.data);
    match (model, codename) {
        (Some(model), Some(codename)) if model_for_codename(codename) == Some(model) => {
            (Some(model), Some(codename))
        }
        (Some(model), _) => (Some(model), codename_for_model(model)),
        (None, Some(codename)) => (model_for_codename(codename), Some(codename)),
        (None, None) => (None, None),
    }
}

fn best_model(data: &[u8]) -> Option<&'static str> {
    let mut best = None;
    let mut best_count = 0usize;
    for model in SUPPORTED_MODELS
        .into_iter()
        .chain(std::iter::once(LAVIE_TAB_9QHD1_MODEL))
    {
        let count = count_token(data, model.as_bytes());
        if count > best_count {
            best = Some(model);
            best_count = count;
        }
    }
    best
}

fn best_codename(data: &[u8]) -> Option<&'static str> {
    let mut best = None;
    let mut best_count = 0usize;
    for (codename, _) in model_codenames() {
        let count = count_token(data, codename.as_bytes());
        if count > best_count {
            best = Some(codename);
            best_count = count;
        }
    }
    best
}

fn count_token(data: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || data.len() < needle.len() {
        return 0;
    }
    let mut count = 0usize;
    let mut index = 0usize;
    while index + needle.len() <= data.len() {
        let before_ok = index == 0 || !data[index - 1].is_ascii_alphanumeric();
        let end = index + needle.len();
        let after_ok = end == data.len() || !data[end].is_ascii_alphanumeric();
        if before_ok && after_ok && data[index..end].eq_ignore_ascii_case(needle) {
            count += 1;
            index = end;
        } else {
            index += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_codename_only_images_through_the_model_table() {
        let pe = PeImage {
            data: b"\0elden_prc_wifi\0".to_vec(),
            sections: Vec::new(),
        };
        assert_eq!(detect(&pe), (Some("TB322FC"), Some("elden")));
    }

    #[test]
    fn detects_model_and_codename_from_build_path() {
        let pe = PeImage {
            data: b"/buildslave/topaz_w_mp/topaz_w_mp\0\0topaz_row_wifi\0".to_vec(),
            sections: Vec::new(),
        };
        assert_eq!(detect(&pe), (Some("TB710FU"), Some("topaz")));
    }

    #[test]
    fn picks_the_dominant_shared_sku_identity() {
        let mut data = Vec::new();
        for _ in 0..3 {
            data.extend_from_slice(b"kirby_w_row_wifi\0");
        }
        data.extend_from_slice(b"lapis_w_patchbuild\0androidboot.name=TB321FU\0TB321FU\0TB520FU\0");
        let pe = PeImage {
            data,
            sections: Vec::new(),
        };
        assert_eq!(detect(&pe), (Some("TB321FU"), Some("kirby")));
    }

    #[test]
    fn model_only_image_gets_its_known_codename() {
        let pe = PeImage {
            data: b"\0TB320FC\0".to_vec(),
            sections: Vec::new(),
        };
        assert_eq!(detect(&pe), (Some("TB320FC"), Some("asphalt")));
    }

    #[test]
    fn unknown_image_has_no_identity() {
        let pe = PeImage {
            data: b"plain firmware\0".to_vec(),
            sections: Vec::new(),
        };
        assert_eq!(detect(&pe), (None, None));
    }
}
