#!/usr/bin/env python3
"""
国产 Linux 桌面（统信 UOS V20 1043–1070 / 银河麒麟 V10 SP1 & V11 / OpenKylin / 通用 Linux）
ELF 二进制兼容性校验工具（纯 Python 零依赖，Win/Linux 通用）。

校验内容：
1. ELF64 架构匹配目标架构（aarch64 / x86_64 / loongarch64）
2. 禁止在 DT_NEEDED 中硬链接任何在国产内网缺失或跨版本冲突的外部 GUI/TLS 库：
   libwebkit2gtk / libsoup / libgtk / libssl / libcrypto / libjavascriptcoregtk
   （注：原生桌面窗口通过运行时 dlopen 动态适配 4.1/4.0，不进入 DT_NEEDED）
3. 解析 .gnu.version_r (SHT_GNU_verneed)，默认验证：
   - 所有 GLIBC_x.y 符号版本 <= 2.28（Debian 10 / UOS 1043–1070 基线，向下全覆盖麒麟 V10 SP1 2.31 及更新系统）
   - 所有 GLIBCXX_x.y.z 符号版本 <= 3.4.25（GCC 8.3 基线，兼容 UOS 1043–1070 与麒麟 V10 SP1 3.4.28 及更新系统）
"""

import argparse
import re
import struct
import sys
from pathlib import Path

EM_MAP = {
    62: "x86_64",
    183: "aarch64",
    258: "loongarch64",
}

FORBIDDEN_LIB_PREFIXES = (
    "libwebkit2gtk",
    "libjavascriptcoregtk",
    "libsoup-",
    "libgtk-3",
    "libgdk-3",
    "libayatana-appindicator",
    "libssl.so",
    "libcrypto.so",
)


def parse_ver(s: str):
    return tuple(int(x) for x in s.split("."))


def read_cstr(blob: bytes, offset: int) -> str:
    end = blob.find(b"\x00", offset)
    if end == -1:
        end = len(blob)
    return blob[offset:end].decode("utf-8", errors="replace")


def inspect_elf(path: Path):
    data = path.read_bytes()
    if data[:4] != b"\x7fELF":
        raise ValueError(f"{path} 不是有效的 ELF 文件")
    ei_class = data[4]
    ei_data = data[5]
    if ei_class != 2 or ei_data != 1:
        raise ValueError(f"仅支持 64 位小端 ELF (class={ei_class}, data={ei_data})")

    e_machine = struct.unpack_from("<H", data, 18)[0]
    e_shoff = struct.unpack_from("<Q", data, 40)[0]
    e_shentsize = struct.unpack_from("<H", data, 58)[0]
    e_shnum = struct.unpack_from("<H", data, 60)[0]

    sections = []
    for i in range(e_shnum):
        off = e_shoff + i * e_shentsize
        sh_name, sh_type, sh_flags, sh_addr, sh_offset, sh_size, sh_link, sh_info, sh_addralign, sh_entsize = (
            struct.unpack_from("<IIQQQQIIQQ", data, off)
        )
        sections.append(
            {
                "type": sh_type,
                "offset": sh_offset,
                "size": sh_size,
                "link": sh_link,
                "info": sh_info,
                "entsize": sh_entsize,
            }
        )

    needed = []
    verneeds = {}  # lib -> list of version strings

    SHT_DYNAMIC = 6
    SHT_GNU_VERNEED = 0x6FFFFFFE
    DT_NEEDED = 1

    for sec in sections:
        if sec["type"] == SHT_DYNAMIC:
            strtab_sec = sections[sec["link"]]
            strtab = data[strtab_sec["offset"] : strtab_sec["offset"] + strtab_sec["size"]]
            pos = sec["offset"]
            end = pos + sec["size"]
            while pos + 16 <= end:
                d_tag, d_val = struct.unpack_from("<qQ", data, pos)
                pos += 16
                if d_tag == 0:
                    break
                if d_tag == DT_NEEDED:
                    needed.append(read_cstr(strtab, d_val))
        elif sec["type"] == SHT_GNU_VERNEED:
            strtab_sec = sections[sec["link"]]
            strtab = data[strtab_sec["offset"] : strtab_sec["offset"] + strtab_sec["size"]]
            pos = sec["offset"]
            for _ in range(sec["info"]):
                vn_version, vn_cnt, vn_file, vn_aux, vn_next = struct.unpack_from("<HHIII", data, pos)
                lib_name = read_cstr(strtab, vn_file)
                aux_pos = pos + vn_aux
                vers = []
                for _ in range(vn_cnt):
                    vna_hash, vna_flags, vna_other, vna_name, vna_next = struct.unpack_from("<IHHII", data, aux_pos)
                    vers.append(read_cstr(strtab, vna_name))
                    if vna_next == 0:
                        break
                    aux_pos += vna_next
                verneeds[lib_name] = vers
                if vn_next == 0:
                    break
                pos += vn_next

    return {
        "arch": EM_MAP.get(e_machine, f"unknown({e_machine})"),
        "needed": needed,
        "verneeds": verneeds,
    }


def main():
    parser = argparse.ArgumentParser(description="校验 ELF 与国产 Linux (UOS 1043–1070 / 银河麒麟 V10–V11) 兼容性")
    parser.add_argument("binary", type=Path, help="目标 ELF 文件路径（可执行文件或 .so）")
    parser.add_argument("--arch", default="aarch64", help="期望架构（默认 aarch64，可选 x86_64）")
    parser.add_argument("--max-glibc", default="2.28", help="允许最高 GLIBC 版本（默认 2.28，覆盖 UOS 1043+ 与麒麟 V10+）")
    parser.add_argument("--max-glibcxx", default="3.4.25", help="允许最高 GLIBCXX 版本（默认 3.4.25，覆盖 UOS 1043+ GCC 8.3 与麒麟 V10+）")
    args = parser.parse_args()

    info = inspect_elf(args.binary)
    print(f"文件: {args.binary}")
    print(f"架构: {info['arch']}")
    print(f"动态库依赖 ({len(info['needed'])}): {', '.join(info['needed']) if info['needed'] else '(无)'}")

    errors = []
    if info["arch"] != args.arch:
        errors.append(f"架构不匹配: 期望 {args.arch}，实际 {info['arch']}")

    for lib in info["needed"]:
        for bad in FORBIDDEN_LIB_PREFIXES:
            if lib.startswith(bad):
                errors.append(f"包含禁止的硬链接外部系统库依赖: {lib}")

    max_glibc = parse_ver(args.max_glibc)
    max_glibcxx = parse_ver(args.max_glibcxx)
    highest_glibc = None
    highest_glibcxx = None

    for lib, vers in info["verneeds"].items():
        for v in vers:
            m = re.match(r"^GLIBC_(\d+(?:\.\d+)+)$", v)
            if m:
                pv = parse_ver(m.group(1))
                if highest_glibc is None or pv > highest_glibc:
                    highest_glibc = pv
                if pv > max_glibc:
                    errors.append(f"GLIBC 版本过高: {v}（来自 {lib}，上限 GLIBC_{args.max_glibc}）")
            m2 = re.match(r"^GLIBCXX_(\d+(?:\.\d+)+)$", v)
            if m2:
                pv = parse_ver(m2.group(1))
                if highest_glibcxx is None or pv > highest_glibcxx:
                    highest_glibcxx = pv
                if pv > max_glibcxx:
                    errors.append(f"GLIBCXX 版本过高: {v}（来自 {lib}，上限 GLIBCXX_{args.max_glibcxx}）")

    if highest_glibc:
        print(f"最高 GLIBC 符号:   GLIBC_{'.'.join(map(str, highest_glibc))} (上限 GLIBC_{args.max_glibc})")
    if highest_glibcxx:
        print(f"最高 GLIBCXX 符号: GLIBCXX_{'.'.join(map(str, highest_glibcxx))} (上限 GLIBCXX_{args.max_glibcxx})")

    if errors:
        print("\n[FAIL] 兼容性校验未通过:")
        for e in errors:
            print(f"  - {e}")
        sys.exit(1)

    print(f"[PASS] 国产 Linux ({info['arch']}, glibc <= {args.max_glibc}, GLIBCXX <= {args.max_glibcxx}) 二进制 ABI 兼容性校验通过！")


if __name__ == "__main__":
    main()
