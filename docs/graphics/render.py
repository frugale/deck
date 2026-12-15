import sys
from pathlib import Path
from playwright.sync_api import sync_playwright

here = Path(__file__).resolve().parent
out = here.parent / "charts"
names = ("overview", "features")
only = sys.argv[1:] or names

with sync_playwright() as p:
    browser = p.chromium.launch(channel="chrome")
    ctx = browser.new_context(viewport={"width": 1000, "height": 900}, device_scale_factor=2)
    page = ctx.new_page()
    for n in only:
        for key, t in (("l", "light"), ("d", "dark")):
            page.goto((here / f"{n}.html").as_uri() + f"?theme={key}")
            page.evaluate("document.fonts.ready")
            page.wait_for_function("document.fonts.check('600 16px Urbanist')")
            page.locator(".card").screenshot(path=str(out / f"{n}-{t}.png"), omit_background=True)
            print(out / f"{n}-{t}.png")
    browser.close()
