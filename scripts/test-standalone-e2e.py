#!/usr/bin/env python3
"""
端到端自测脚本：拉起本地 ticketchan-kylin 离线独立服务，验证：
1. 未携带 Token 访问首页 / API 返回 403 / 401（安全隔离）
2. 携带会话 Token 访问首页返回注入了 tauri-bridge.js 的完整 HTML
3. 静态资源（app.js / print.js / layout.js / ocr.js / styles.css / favicon.png）全部内嵌可访问
4. /api/invoke 核心命令（get_config / get_app_version / check_for_updates 零外网 / get_printers / export_diagnostics）
5. /api/upload 落盘 + parse_xml_invoice 真实解析数电票 XML
6. /api/shutdown 优雅退出并自动清理会话临时目录
"""

import json
import re
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

SAMPLE_XML = """<?xml version="1.0" encoding="UTF-8"?>
<EInvoice>
  <Header>
    <EIid>24112000000012345678</EIid>
  </Header>
  <EInvoiceData>
    <SellerInformation>
      <SellerIdNum>91110108MA01234567</SellerIdNum>
      <SellerName>测试国产化科技有限公司</SellerName>
    </SellerInformation>
    <BuyerInformation>
      <BuyerIdNum>91110108MA09876543</BuyerIdNum>
      <BuyerName>银河麒麟测试单位</BuyerName>
    </BuyerInformation>
    <BasicInformation>
      <TotalAmWithoutTax>100.00</TotalAmWithoutTax>
      <TotalTaxAm>6.00</TotalTaxAm>
      <TotalTax-includedAmount>106.00</TotalTax-includedAmount>
      <IssueTime>2026-05-01 10:00:00</IssueTime>
    </BasicInformation>
    <IssuItemInformation>
      <ItemName>*信息技术服务*国产化适配服务</ItemName>
    </IssuItemInformation>
  </EInvoiceData>
  <TaxSupervisionInfo>
    <InvoiceNumber>24112000000012345678</InvoiceNumber>
    <IssueTime>2026-05-01</IssueTime>
  </TaxSupervisionInfo>
</EInvoice>
""".encode("utf-8")


def http_req(url, method="GET", data=None, headers=None):
    req = urllib.request.Request(url, data=data, method=method, headers=headers or {})
    try:
        with urllib.request.urlopen(req, timeout=15) as resp:
            return resp.status, resp.read(), dict(resp.headers)
    except urllib.error.HTTPError as e:
        return e.code, e.read(), dict(e.headers)


def main():
    exe_name = "ticketchan-kylin.exe" if sys.platform == "win32" else "ticketchan-kylin"
    candidates = [
        ROOT / "src-tauri" / "target" / "debug" / exe_name,
        ROOT / "src-tauri" / "target" / "release" / exe_name,
    ]
    bin_path = next((p for p in candidates if p.is_file()), None)
    if not bin_path:
        raise RuntimeError(f"未找到可执行文件: {candidates}")

    print(f"▶ 启动离线独立服务自测: {bin_path}")
    proc = subprocess.Popen(
        [str(bin_path), "--port", "0", "--no-browser"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )

    try:
        launch_url = None
        deadline = time.time() + 15
        while time.time() < deadline:
            line = proc.stdout.readline()
            if not line:
                if proc.poll() is not None:
                    raise RuntimeError(f"进程提前退出 ({proc.returncode}): {proc.stderr.read()}")
                time.sleep(0.05)
                continue
            print("  [srv]", line.rstrip())
            m = re.search(r"(http://127\.0\.0\.1:\d+/\?token=[0-9a-f]+)", line)
            if m:
                launch_url = m.group(1)
                break
        if not launch_url:
            raise RuntimeError("超时未读取到本地监听地址")

        parsed = urllib.parse.urlparse(launch_url)
        base = f"{parsed.scheme}://{parsed.netloc}"
        token = urllib.parse.parse_qs(parsed.query)["token"][0]
        auth_headers = {"X-TicketChan-Token": token}

        # 1. 无 Token 访问必须被拒绝
        status, _, _ = http_req(f"{base}/")
        assert status == 403, f"无 Token 访问 / 应返回 403，实际 {status}"
        status, _, _ = http_req(
            f"{base}/api/invoke",
            method="POST",
            data=json.dumps({"cmd": "get_app_version"}).encode(),
            headers={"Content-Type": "application/json"},
        )
        assert status == 401, f"无 Token 访问 /api/invoke 应返回 401，实际 {status}"
        print("  ✓ [1/6] 会话 Token 安全鉴权通过")

        # 2. 首页与静态资源
        status, body, _ = http_req(launch_url)
        assert status == 200 and b"/tauri-bridge.js" in body and token.encode() in body
        for asset in ["/tauri-bridge.js", "/app.js", "/print.js", "/layout.js", "/ocr.js", "/styles.css", "/favicon.png"]:
            st, b, _ = http_req(f"{base}{asset}")
            assert st == 200 and len(b) > 100, f"静态资源 {asset} 异常: {st}"
        print("  ✓ [2/6] 内嵌前端静态资源与桥接注入通过")

        def invoke(cmd, args=None):
            st, raw, _ = http_req(
                f"{base}/api/invoke",
                method="POST",
                data=json.dumps({"cmd": cmd, "args": args or {}}).encode("utf-8"),
                headers={"Content-Type": "application/json", **auth_headers},
            )
            assert st == 200, f"{cmd} HTTP {st}: {raw}"
            obj = json.loads(raw.decode("utf-8"))
            assert obj.get("ok"), f"{cmd} 返回失败: {obj}"
            return obj.get("data")

        # 3. 核心配置与离线更新检查（必须秒返无外网请求）
        cfg = invoke("get_config")
        assert cfg["standalone"] is True and cfg["offlineMode"] is True and cfg["renderDpi"] == 300
        ver = invoke("get_app_version")
        assert ver
        t0 = time.time()
        upd = invoke("check_for_updates")
        assert upd["has_update"] is False and (time.time() - t0) < 1.0
        printers = invoke("get_printers")
        assert isinstance(printers, list)
        print(f"  ✓ [3/6] 配置/版本/离线无外网检查/打印机枚举通过 (v{ver}, {len(printers)} 台打印机)")

        # 4. 上传数电票 XML 并调用 Rust invoice-engine 解析
        st, raw, _ = http_req(
            f"{base}/api/upload?filename=" + urllib.parse.quote("测试数电票.xml"),
            method="POST",
            data=SAMPLE_XML,
            headers={"Content-Type": "application/octet-stream", **auth_headers},
        )
        assert st == 200
        up = json.loads(raw.decode("utf-8"))
        assert up["ok"] and up["path"].endswith("测试数电票.xml")
        xml_info = invoke("parse_xml_invoice", {"xmlPath": up["path"]})
        assert xml_info["invoiceNo"] == "24112000000012345678", f"XML 解析不符: {xml_info}"
        assert abs(xml_info["amountTax"] - 106.0) < 0.01
        assert "测试国产化科技有限公司" in (xml_info.get("sellerName") or "")
        print("  ✓ [4/6] 本地上传落盘 + XML 数电票直提通过")

        # 5. 诊断报告导出（验证包含脱敏及架构信息）
        diag = invoke(
            "export_diagnostics",
            {"files": [{"path": up["path"], "summary": "测试摘要"}], "exportedAt": "2026-12-14"},
        )
        assert "离线独立版" in diag and "测试国产化科技有限公司" not in diag
        print("  ✓ [5/6] 诊断报告生成与脱敏校验通过")

        # 6. 优雅关闭与会话临时目录清理
        st, _, _ = http_req(f"{base}/api/shutdown", method="POST", headers=auth_headers)
        assert st == 200
        proc.wait(timeout=10)
        assert not Path(up["path"]).exists(), "退出后临时上传目录未清理"
        print("  ✓ [6/6] 优雅退出与临时目录清理通过")
        print("\n✅ 离线独立版端到端自测全部通过！")
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except Exception:
                proc.kill()


if __name__ == "__main__":
    main()
