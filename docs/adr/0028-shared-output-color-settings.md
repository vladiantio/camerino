# Share Output color settings across Recording and Stream

Color space and color range describe how the Canvas is converted to YUV and tagged in the encoded video bitstream. Previously each Output had its own optional `color_space` and `color_range` keys under `[recording]` and `[stream]`, and each **Encoder options** expander in Preferences showed its own dropdowns. The composed signal has one color interpretation, so per-Output values could only drift.

A Profile now stores `color_space` (`bt709` default or `bt601`) and `color_range` (`limited` default or `full`) at the top level, and both Recording and Stream use them for GPU conversion and encoder VUI. `scale_filter` and all codec-specific settings remain per Output. Preferences shows a shared **Output color** section between Canvas and Recording and removes Color space and Color range from both **Encoder options** expanders.

Legacy profiles are migrated on startup: every `profiles/*.toml` is read, resolved and rewritten with the shared root keys, dropping `color_space` and `color_range` from `[recording]` and `[stream]`. When the legacy sections disagree, `[stream]` wins over `[recording]`; if only one section sets a value, that value is used, and if neither does, the defaults apply. If shared root keys and legacy keys coexist, the shared keys win. Legacy keys are still accepted on load so old or hand-edited profiles migrate whenever they are loaded, but they are never serialized again. A failed rewrite leaves the profile usable with migrated values in memory and reports the error without blocking startup.

Amended by ADR 0029: `scale_filter` is removed from Outputs entirely; Outputs use the Canvas resolution 1:1 without scaling.
