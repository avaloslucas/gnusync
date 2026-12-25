#!/usr/bin/env python3
"""Genera íconos vectoriales estilo macOS/iCloud para GNUSync y System Tray usando Cairo."""

import math
import os
import cairo

ICONS_DIR = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "src-tauri", "icons")
os.makedirs(ICONS_DIR, exist_ok=True)


def draw_squircle(ctx, x, y, w, h, r):
    ctx.new_sub_path()
    ctx.arc(x + w - r, y + r, r, -math.pi / 2, 0)
    ctx.arc(x + w - r, y + h - r, r, 0, math.pi / 2)
    ctx.arc(x + r, y + h - r, r, math.pi / 2, math.pi)
    ctx.arc(x + r, y + r, r, math.pi, 3 * math.pi / 2)
    ctx.close_path()


def draw_cloud(ctx, cx, cy, scale):
    ctx.save()
    ctx.translate(cx, cy)
    ctx.scale(scale, scale)
    ctx.new_path()
    # Clean iCloud-inspired cloud silhouette
    ctx.arc(-0.34, 0.14, 0.23, math.pi * 0.5, math.pi * 1.48)
    ctx.arc(-0.10, -0.10, 0.30, math.pi * 1.08, math.pi * 1.92)
    ctx.arc(0.24, -0.02, 0.22, math.pi * 1.38, math.pi * 0.18)
    ctx.arc(0.37, 0.17, 0.20, -math.pi * 0.35, math.pi * 0.5)
    ctx.line_to(-0.34, 0.37)
    ctx.close_path()
    ctx.restore()


def render_app_icon(size, filename):
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    ctx = cairo.Context(surface)
    ctx.set_antialias(cairo.ANTIALIAS_BEST)

    pad = size * 0.06
    w = size - 2 * pad
    r = w * 0.235

    # Soft macOS drop shadow
    ctx.save()
    draw_squircle(ctx, pad, pad + size * 0.015, w, w, r)
    ctx.set_source_rgba(0.03, 0.14, 0.36, 0.22)
    ctx.fill()
    ctx.restore()

    # Main squircle gradient (Apple sky-blue to cobalt)
    draw_squircle(ctx, pad, pad, w, w, r)
    grad = cairo.LinearGradient(pad, pad, pad, pad + w)
    grad.add_color_stop_rgba(0.0, 0.27, 0.67, 1.0, 1.0)   # #45ABFF
    grad.add_color_stop_rgba(0.55, 0.08, 0.48, 0.98, 1.0) # #147AFA
    grad.add_color_stop_rgba(1.0, 0.04, 0.31, 0.85, 1.0)  # #0A4FD9
    ctx.set_source(grad)
    ctx.fill_preserve()

    # Subtle glossy inner rim
    ctx.set_line_width(max(1.0, size * 0.012))
    rim = cairo.LinearGradient(pad, pad, pad, pad + w)
    rim.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.45)
    rim.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.08)
    ctx.set_source(rim)
    ctx.stroke()

    # Cloud silhouette
    draw_cloud(ctx, size * 0.50, size * 0.50, size * 0.56)
    cloud_grad = cairo.LinearGradient(0, size * 0.25, 0, size * 0.78)
    cloud_grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 1.0)
    cloud_grad.add_color_stop_rgba(1.0, 0.90, 0.96, 1.0, 0.96)
    ctx.set_source(cloud_grad)
    ctx.fill()

    # Subtle bidirectional sync arc inside cloud
    ctx.save()
    ctx.translate(size * 0.50, size * 0.55)
    ring_r = size * 0.105
    lw = max(1.6, size * 0.026)
    ctx.set_line_width(lw)
    ctx.set_line_cap(cairo.LINE_CAP_ROUND)
    ctx.set_source_rgba(0.07, 0.44, 0.94, 0.92)

    # Top arc
    ctx.new_path()
    ctx.arc(0, 0, ring_r, math.pi * 1.15, math.pi * 1.90)
    ctx.stroke()
    # Bottom arc
    ctx.new_path()
    ctx.arc(0, 0, ring_r, math.pi * 0.15, math.pi * 0.90)
    ctx.stroke()

    # Tiny arrowheads
    a_size = size * 0.036
    # Right-top arrow
    ax = ring_r * math.cos(math.pi * 1.90)
    ay = ring_r * math.sin(math.pi * 1.90)
    ctx.move_to(ax - a_size * 0.9, ay - a_size * 0.4)
    ctx.line_to(ax + a_size * 0.15, ay + a_size * 0.2)
    ctx.line_to(ax + a_size * 0.45, ay - a_size * 0.9)
    ctx.stroke()

    # Left-bottom arrow
    bx = ring_r * math.cos(math.pi * 0.90)
    by = ring_r * math.sin(math.pi * 0.90)
    ctx.move_to(bx + a_size * 0.9, by + a_size * 0.4)
    ctx.line_to(bx - a_size * 0.15, by - a_size * 0.2)
    ctx.line_to(bx - a_size * 0.45, by + a_size * 0.9)
    ctx.stroke()
    ctx.restore()

    out_path = os.path.join(ICONS_DIR, filename)
    surface.write_to_png(out_path)


def render_tray_icon(state, filename, size=64):
    surface = cairo.ImageSurface(cairo.FORMAT_ARGB32, size, size)
    ctx = cairo.Context(surface)
    ctx.set_antialias(cairo.ANTIALIAS_BEST)

    # Monochrome white cloud (high contrast on Ubuntu GNOME dark top bar)
    draw_cloud(ctx, size * 0.46, size * 0.48, size * 0.66)
    if state == "paused":
        ctx.set_source_rgba(0.82, 0.84, 0.88, 0.72)
    else:
        ctx.set_source_rgba(0.97, 0.98, 1.0, 0.96)
    ctx.fill()

    # Status badge in bottom-right
    bx, by, br = size * 0.75, size * 0.72, size * 0.21
    ctx.new_path()
    ctx.arc(bx, by, br, 0, 2 * math.pi)
    if state == "idle":
        ctx.set_source_rgba(0.16, 0.78, 0.41, 1.0)  # Apple green
    elif state == "syncing":
        ctx.set_source_rgba(0.08, 0.52, 1.0, 1.0)   # Apple blue
    elif state == "paused":
        ctx.set_source_rgba(0.55, 0.58, 0.64, 1.0)  # Cool gray
    else:
        ctx.set_source_rgba(0.96, 0.62, 0.04, 1.0)  # Amber alert
    ctx.fill()

    # Glyph inside badge
    ctx.set_source_rgba(1.0, 1.0, 1.0, 1.0)
    ctx.set_line_width(size * 0.055)
    ctx.set_line_cap(cairo.LINE_CAP_ROUND)
    ctx.set_line_join(cairo.LINE_JOIN_ROUND)

    if state == "idle":
        ctx.move_to(bx - br * 0.45, by + br * 0.02)
        ctx.line_to(bx - br * 0.12, by + br * 0.36)
        ctx.line_to(bx + br * 0.48, by - br * 0.32)
        ctx.stroke()
    elif state == "syncing":
        ctx.new_path()
        ctx.arc(bx, by, br * 0.48, math.pi * 0.2, math.pi * 1.55)
        ctx.stroke()
    elif state == "paused":
        ctx.move_to(bx - br * 0.25, by - br * 0.35)
        ctx.line_to(bx - br * 0.25, by + br * 0.35)
        ctx.move_to(bx + br * 0.25, by - br * 0.35)
        ctx.line_to(bx + br * 0.25, by + br * 0.35)
        ctx.stroke()
    else:
        ctx.move_to(bx, by - br * 0.38)
        ctx.line_to(bx, by + br * 0.08)
        ctx.stroke()
        ctx.new_path()
        ctx.arc(bx, by + br * 0.38, size * 0.032, 0, 2 * math.pi)
        ctx.fill()

    surface.write_to_png(os.path.join(ICONS_DIR, filename))


if __name__ == "__main__":
    render_app_icon(32, "32x32.png")
    render_app_icon(128, "128x128.png")
    render_app_icon(256, "128x128@2x.png")
    render_app_icon(512, "icon.png")

    render_tray_icon("idle", "tray-idle.png")
    render_tray_icon("syncing", "tray-syncing.png")
    render_tray_icon("paused", "tray-paused.png")
    render_tray_icon("alert", "tray-alert.png")
    print("Generated GNUSync app and tray icons in", ICONS_DIR)
