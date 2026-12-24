"""Original geometric reference examples, generated locally for Burrow.
Requires Pillow only when regenerating; app builds use the committed PNGs.
"""
from pathlib import Path
from PIL import Image, ImageDraw

root = Path(__file__).resolve().parent
size = (720, 480)
image = Image.new('RGB', size, '#f0ede5')
draw = ImageDraw.Draw(image)
for box, colour in [((36,36,338,444),'#be502f'),((362,36,684,222),'#d9ae52'),((362,246,512,444),'#40564f'),((536,246,684,444),'#b7c7b5')]:
    draw.rectangle(box, fill=colour)
draw.ellipse((110,140,264,294), fill='#eddfbb')
image.save(root/'colour.png', optimize=True)

image = Image.new('RGB', size, '#dfe3ec')
draw = ImageDraw.Draw(image)
draw.rectangle((40,40,680,440), fill='#faf9f5')
draw.rectangle((72,72,299,408), fill='#65638c')
draw.ellipse((105,155,265,315), fill='#c3b4dd')
for y, width in [(83,286),(111,222),(173,302),(190,266),(207,282),(291,302),(308,248),(325,286)]:
    draw.rectangle((335,y,335+width,y+(11 if y<150 else 5)), fill='#33364a' if y<150 else '#bfc2c8')
draw.rectangle((335,370,431,405), fill='#d28560')
image.save(root/'layout.png', optimize=True)

image = Image.new('RGB', size)
pixels=image.load()
for y in range(size[1]):
    for x in range(size[0]):
        t=max(0,1-((x-470)**2+(y-145)**2)**0.5/540)
        pixels[x,y]=(int(29+158*t),int(42+136*t),int(50+84*t))
draw=ImageDraw.Draw(image)
draw.rectangle((110,198,310,480), fill='#203c3f')
draw.polygon([(310,198),(440,130),(440,411),(310,480)], fill='#3f6864')
draw.polygon([(110,198),(240,130),(440,130),(310,198)], fill='#c0b795')
image.save(root/'light.png', optimize=True)
