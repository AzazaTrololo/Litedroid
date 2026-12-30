# Where the built-in profiles come from

Only the values are in this project, not the source files.

| Profile | Sources |
|---|---|
| `pixel8` | [build.prop](https://github.com/xdaGari/tadiphone-buildprop-archive/tree/main/google/shiba/shiba-user-14-AP2A.240605.024-11860263-release-keys), [Google's specifications](https://support.google.com/pixelphone/answer/7158570?hl=en) |
| `galaxy-s24` (SM-S921B) | [build.prop](https://github.com/xdaGari/tadiphone-buildprop-archive/tree/main/samsung/e1s/e1sxxx-user-14-UP1A.231005.007-S921BXXU1AXCB-release-keys), [logs of a phone with Android 17](https://github.com/LarissaGiovanna/riOS/tree/HEAD/docs/medicoes/pre-validacao-galaxy) |
| `redmi-note-15-5g` (25098RA98G) | [firmware dump, Android 16](https://github.com/wkcw-dump/redmi_kunzite_dump), [Xiaomi's specifications](https://www.mi.com/global/product/redmi-note-15-5g/specs/); `SOC_MODEL` confirmed by a [third-party list](https://github.com/itsrhotaudevvy/CarbonHV/blob/HEAD/docs/SUPPORT_MATRIX.md) |

The GPU names in `[gpu]` come from the browser statistics of web3dsurvey: [ARM](https://web3dsurvey.com/webgl/vendors/ARM), [Qualcomm](https://web3dsurvey.com/webgl/vendors/Qualcomm), [Samsung](https://web3dsurvey.com/webgl/vendors/Samsung%20Electronics%20Co.%2C%20Ltd.). The statistics do not say which phone sent a name; the link to a model goes through its chip (Tensor G3, Snapdragon 6 Gen 3, Exynos 2400). They were not read from these phones themselves.
