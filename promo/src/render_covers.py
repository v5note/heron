#!/usr/bin/env python3
"""Render Douyin-ready landscape (1200x900, 4:3) and portrait (900x1200, 3:4) covers."""
import asyncio
from pathlib import Path
from playwright.async_api import async_playwright

HERE = Path(__file__).resolve().parent
PROMO = HERE.parent


async def main():
    async with async_playwright() as pw:
        browser = await pw.chromium.launch(
            channel="chrome", headless=True,
            args=["--allow-file-access-from-files", "--disable-web-security",
                  "--force-color-profile=srgb", "--hide-scrollbars"]
        )
        for mode, w, h, name in [
            ("landscape", 1200, 900, "heron-cover-landscape.png"),
            ("portrait", 900, 1200, "heron-cover-portrait.png"),
        ]:
            page = await browser.new_page(viewport={"width": w, "height": h}, device_scale_factor=1)
            await page.goto((HERE / "cover.html").as_uri() + f"?mode={mode}")
            await page.evaluate("window.READY")
            out = PROMO / name
            await page.screenshot(path=str(out))
            print("wrote", out)
            await page.close()
        await browser.close()


if __name__ == "__main__":
    asyncio.run(main())
