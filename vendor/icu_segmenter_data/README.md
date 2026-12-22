> **Modified copy for RCSTalk.** `icu_segmenter_data` 2.4.0 without the Chinese and Japanese
> dictionary (`data/segmenter_dictionary_auto_v2.rs.data` is empty), about 2 MB less in the
> program. It only finds words in Chinese and Japanese text, which RCSTalk never asks for: Slint
> uses `unicode-segmentation` for the double-click. Line breaks do not need it (checked). Everything else is unchanged. License: Unicode-3.0, see `LICENSE`.

# icu_segmenter_data [![crates.io](https://img.shields.io/crates/v/icu_segmenter_data)](https://crates.io/crates/icu_segmenter_data)

<!-- cargo-rdme start -->

Data for the `icu_segmenter` crate

This data was generated with CLDR version 49.0.0, Unicode version 18.0.0, and
LSTM segmenter version v0.1.0.

<!-- cargo-rdme end -->

## More Information

For more information on development, authorship, contributing etc. please visit [`ICU4X home page`](https://github.com/unicode-org/icu4x).
