"""Rewrite the device identity inside Android build.prop files."""
import re
from dataclasses import dataclass


@dataclass(frozen=True)
class Profile:
    brand: str
    manufacturer: str
    model: str
    name: str
    device: str


# Experiment values only; stage 3 replaces them with sourced profiles.
PROFILES = {
    "pixel8": Profile("google", "Google", "Pixel 8", "shiba", "shiba"),
    "s24": Profile("samsung", "samsung", "SM-S921B", "e1sxxx", "e1s"),
}

IDENTITY = re.compile(r"ro\.product\.(?:\w+\.)?(brand|manufacturer|model|name|device)")
FINGERPRINT = re.compile(r"ro\.(?:\w+\.)?build\.fingerprint")


def parse(text):
    pairs = (line.split("=", 1) for line in text.splitlines()
             if "=" in line and not line.startswith("#"))
    return {key.strip(): value for key, value in pairs}


def apply_profile(text, profile):
    out = []
    for line in text.split("\n"):
        key, sep, value = line.partition("=")
        if sep and not line.startswith("#"):
            identity = IDENTITY.fullmatch(key)
            if identity:
                value = getattr(profile, identity[1])
            elif FINGERPRINT.fullmatch(key) and ":" in value:
                build = value.split(":", 1)[1]
                value = f"{profile.brand}/{profile.name}/{profile.device}:{build}"
            elif key == "ro.build.product":
                value = profile.device
            line = f"{key}={value}"
        out.append(line)
    return "\n".join(out)
