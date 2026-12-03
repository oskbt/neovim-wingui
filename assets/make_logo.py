"""assets/logo_src.png (作者作成のリボン風 W ロゴ) から icon.png / icon.ico を書き出す。

実行: python -I assets/make_logo.py
"""
from pathlib import Path
from PIL import Image

HERE = Path(__file__).resolve().parent

img = Image.open(HERE / "logo_src.png").convert("RGBA")

# 透明部分を詰めて正方形に収める (余白は辺の 4%)
bbox = img.getbbox()
crop = img.crop(bbox)
side = int(max(crop.size) * 1.08)
square = Image.new("RGBA", (side, side), (0, 0, 0, 0))
square.paste(crop, ((side - crop.size[0]) // 2, (side - crop.size[1]) // 2))

base = square.resize((256, 256), Image.LANCZOS)
base.save(HERE / "icon.png")
sizes = [16, 24, 32, 48, 64, 128, 256]
base.save(HERE / "icon.ico", sizes=[(s, s) for s in sizes])
print("wrote", HERE / "icon.png", HERE / "icon.ico")
