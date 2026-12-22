# Prints the rows of the waylock prompt and the colors of its glyphs in a
# screenshot:
#
#     top bottom white gray
#
# top and bottom are the first and the last row with a glyph pixel (a pixel
# with another color than the top left pixel). white and gray are the numbers
# of pixels in the text color (0xffffff) and in the dim color (0x808080).
# Terminus is a bitmap font, thus the glyphs have no other colors. With no
# glyph pixel, the script prints "none".
#
# Usage: lock_status.py <png>
import sys

from PIL import Image

image = Image.open(sys.argv[1]).convert("RGB")
width, height = image.size
background = image.getpixel((0, 0))
pixels = image.load()
rows = []
white = gray = 0
for y in range(height):
    for x in range(width):
        pixel = pixels[x, y]
        if pixel != background:
            rows.append(y)
            if pixel == (255, 255, 255):
                white += 1
            elif pixel == (128, 128, 128):
                gray += 1
if not rows:
    print("none")
else:
    print(f"{min(rows)} {max(rows)} {white} {gray}")
