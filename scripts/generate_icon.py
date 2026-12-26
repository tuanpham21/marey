"""Generate the custom multi-resolution app icon for Marey (assets/marey-icon-512.png & assets/marey.ico)."""
from pathlib import Path

from PIL import Image, ImageDraw


def draw_icon(size: int = 1024) -> Image.Image:
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)

    pad = int(size * 0.055)
    r = int(size * 0.225)
    box = [pad, pad, size - pad, size - pad]

    # Subtle elevation shadow at bottom edge
    shadow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    sd = ImageDraw.Draw(shadow)
    sd.rounded_rectangle(
        [pad, pad + int(size * 0.016), size - pad, size - pad + int(size * 0.016)],
        radius=r,
        fill=(0, 0, 0, 110),
    )
    img = Image.alpha_composite(img, shadow)
    draw = ImageDraw.Draw(img)

    # Machined warm-obsidian outer chassis
    draw.rounded_rectangle(box, radius=r, fill=(26, 24, 21, 255))
    draw.rounded_rectangle(box, radius=r, outline=(74, 69, 60, 255), width=max(4, size // 92))

    # Recessed silver-gelatin glass plate interior
    inner = pad + int(size * 0.032)
    draw.rounded_rectangle(
        [inner, inner, size - inner, size - inner],
        radius=int(r * 0.86),
        fill=(13, 12, 11, 255),
        outline=(44, 41, 36, 255),
        width=max(2, size // 240),
    )

    cy = size // 2
    # Fine calibration grid & horizontal rail
    for frac in (0.24, 0.41, 0.59, 0.76):
        gx = int(size * frac)
        draw.line([(gx, int(size * 0.16)), (gx, int(size * 0.84))], fill=(30, 28, 25, 255), width=max(2, size // 320))
    draw.line([(int(size * 0.15), cy), (int(size * 0.85), cy)], fill=(58, 54, 47, 255), width=max(3, size // 210))

    # Corner darkroom L-registration marks
    m_off = int(size * 0.15)
    m_len = int(size * 0.062)
    m_w = max(3, size // 140)
    m_col = (156, 146, 130, 195)
    marks = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    md = ImageDraw.Draw(marks)
    for (x, y, dx, dy) in [
        (m_off, m_off, m_len, m_len),
        (size - m_off, m_off, -m_len, m_len),
        (m_off, size - m_off, m_len, -m_len),
        (size - m_off, size - m_off, -m_len, -m_len),
    ]:
        md.line([(x, y), (x + dx, y)], fill=m_col, width=m_w)
        md.line([(x, y), (x, y + dy)], fill=m_col, width=m_w)
    img = Image.alpha_composite(img, marks)

    # True alpha-composited Marey multi-exposure optical trail harmonized with Direction B (Braun/Leica):
    # warm silver-limestone exposures accelerating across darkroom glass -> crisp ivory lens + Braun signal-orange (#D9521E) vernier!
    exposures = [
        (0.245, 0.120, (218, 212, 198, 30), (218, 212, 198, 105)),
        (0.360, 0.128, (226, 220, 206, 52), (226, 220, 206, 155)),
        (0.515, 0.136, (235, 230, 218, 86), (235, 230, 218, 205)),
        (0.755, 0.140, (217, 82, 30, 62), (236, 100, 48, 210)),      # signal-orange overshoot echo
        (0.668, 0.148, (236, 233, 224, 245), (255, 253, 248, 255)),  # crisp anodized alabaster/ivory lens
    ]

    for x_f, r_f, fill_c, stroke_c in exposures:
        layer = Image.new("RGBA", (size, size), (0, 0, 0, 0))
        ld = ImageDraw.Draw(layer)
        ex = int(size * x_f)
        er = int(size * r_f)
        ld.ellipse(
            [ex - er, cy - er, ex + er, cy + er],
            fill=fill_c,
            outline=stroke_c,
            width=max(5, size // 105),
        )
        img = Image.alpha_composite(img, layer)

    # Crisp dark optical aperture pupil inside settled lens + Braun signal-orange vernier tick
    top = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    td = ImageDraw.Draw(top)
    px = int(size * 0.668)
    pr_inner = int(size * 0.056)
    td.ellipse(
        [px - pr_inner, cy - pr_inner, px + pr_inner, cy + pr_inner],
        fill=(20, 21, 19, 255),
        outline=(217, 82, 30, 245),
        width=max(4, size // 140),
    )

    # Single sharp Braun signal-orange (#D9521E) vernier marker at overshoot peak
    vx = int(size * 0.755)
    td.line(
        [(vx, int(size * 0.20)), (vx, int(size * 0.315))],
        fill=(217, 82, 30, 255),
        width=max(7, size // 76),
    )
    vr = max(7, size // 56)
    td.ellipse([vx - vr, cy - vr, vx + vr, cy + vr], fill=(217, 82, 30, 255))
    img = Image.alpha_composite(img, top)

    return img


def main() -> None:
    root = Path(__file__).resolve().parent.parent
    assets = root / "assets"
    assets.mkdir(parents=True, exist_ok=True)

    master = draw_icon(1024)
    png_512 = master.resize((512, 512), Image.Resampling.LANCZOS)
    png_512.save(assets / "marey-icon-512.png", format="PNG")

    ico_sizes = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    master.save(assets / "marey.ico", format="ICO", sizes=ico_sizes)
    print(f"Generated {assets / 'marey-icon-512.png'} and {assets / 'marey.ico'}")


if __name__ == "__main__":
    main()
