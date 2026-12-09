# Requirements (from the owner)

These are the owner's words from the first session, kept verbatim where possible. They
define the product. Anything not listed here needs the owner's approval before it's built.

## Original brief

> The new software that will be developed here is a minimal, lean version of adobe camera
> raw. Its name is Ljós, from the viking word for Light. […] check your work, not only
> through tests, but also visually starting up the application, interacting with it and
> taking screenshots, obviously headless.
>
> - code: rust […] performant and memory safe.
> - hardware acceleration: necessary for performance.
> - os: windows, linux and macos.
> - import multiple photos, prioritizing functionality of nikon NEF, other formats too if
>   library include that without additional effort. Options to mark them for deletion
>   (conveniently moves them somewhere else in the app or something, then does not send
>   them to the trash but in a subfolder). Assumes a fast ssd where photos are stored, for
>   loading ram etc logic. Takes into account limited ram and loading potentially hundreds
>   of raw files.
> - saving metadata like CR does.
> - whole processing pipeline with the same structure (order, algorithms) as
>   lightroom/camera raw: denoise (luma, chroma: especially good chroma algorithm that deals
>   with the chroma blobs of digital sensors), exposure, contrast, auto button, highlights,
>   shadows, whites, blacks, white balance, post-crop vignette, grain (film grain), glow
>   (emulating film), hsl adjustments (a bit different from camera raw here: I want a blank
>   slate to start with, with a global control to add and remove control points, and every
>   control point, corresponding to a point in the hsl space, has a few sliders to control
>   it: h (which hue is affected), s (which saturation) and l (which luma), and the three
>   sliders to control the gaussian "q" for each one (how wide is the affected range in the
>   3d color space), then for the selected color(s), the three saturation, luma and hue
>   sliders to actually affect the colors.), optics profile corrections (again, via library
>   and database, prioritizing the presence of nikon d3200 with the 18-55 kit lens and the
>   50mm f1.8 nikon lens, but if thousands of other camera models and lenses come with the
>   same database for free, even better), the three color grading wheels, sharpening,
>   texture, clarity, dehaze.
> - the following tools: crop (with free and constrained proportions modes), rotate/adjust
>   angle (with a slider that auto-crops while rotating, same as camera raw and
>   lightroom!), rotate by 90 degrees, circular and gradient masks.
> - full accurate color management throughout.
> - multiple format export, priority on outstanding jpg support
>
> whatever is outside the requirements most probably I don't want, or maybe I forgot. If
> you think some feature as important bring it up to me before implementing it.
>
> do not reinvent the wheel where a library exists already doing some part of the job.

## Added during the first session

- **Reference color point.** The owner wanted a camera-independent reference for color and
  contrast, "like an IR". This is the camera matrix into scene-linear ProPhoto D50 (see
  color-and-tone.md). Every tool works from there.
- **Kodak Gold 200 profile.** It must be "either present and accurate … or absent. No
  estimations." It is a profile separate from the general color, tone, contrast and white
  balance tools, and it "also activates the glow and grain sliders to emulate those too, at
  the right intensity."
  - No open measured data exists, so the owner chose **datasheet simulation**: spektrafilm,
    built from Kodak's E-7022 data. That choice makes the project GPLv3.
- **Reference projects.** RapidRAW is AGPL: ideas only, no code. LightCraft is MIT/Apache.
  Both were read through a research agent.
- **Subagents.** Use Sonnet at medium effort for:
  - web research,
  - one final code/architecture review pass (no repeated nit-picking reviews),
  - a dedicated testing agent that runs test scripts and inspects screenshots, so the main
    context stays clean.

  Propose any other repetitive, context-polluting use before doing it.

## Added in the second session

The owner asked for these (several were first-session proposals):

- **Sidecars** in their own format ("like xmp2"), not overlapping Adobe's; the crop
  written into the sidecar.
- **Preview.** Work from the full original picture with a sharp downscaling filter, so
  the fit view isn't soft; smooth mouse-wheel zoom; perceived noise/grain the same zoomed
  in and out; no lag when zoomed in (don't recompute the whole image on a slider move).
- **Monitor profile** detected automatically instead of chosen: Windows first and done
  well, Linux and macOS as far as possible.
- **Library:** the filmstrip can be scrolled past the selection without snapping back;
  filmstrip below or on the left (movable); a global interface zoom toggle.
- **Editing:** undo/redo; a smooth histogram (256 bins interpolated to the screen);
  copy/paste settings between photos; vibrance and saturation; EXIF orientations
  respected.
- **Crop:** no odd behavior when dragging outside the frame or when the crop touches the
  border; no black triangle when straightening with a corner on the image edge.
- **Right panel:** sections delineated by horizontal lines, not collapsible, no section
  names; main and secondary sliders visually different (not collapsible); custom WB not
  selectable; an eyedropper icon instead of "Pick"; Alt shows Camera Raw-like views,
  especially the HSL ranges as a mask.
- **Mouse wheel over the panel only scrolls it.** It never changes a slider value, on
  the track or on the number (this replaces an earlier request for finer wheel steps over
  the number).
- **Three presets:**
  - **Reset:** camera default, as-shot WB, everything else zero.
  - **Auto:** auto WB, auto tone, auto NR (luma and chroma), lens corrections, CA removal:
    "a clean slate".
  - **Kodak Gold 200:** correct tones, lens and CA correction, auto WB; it locks and greys
    out what would leave the look ("there are reset and auto for that"), except the grain,
    which starts a bit lower than before with zero color grain. The panel gets a slightly
    warmer background with faint noise.
  - Moving a setting away from a preset shows a non-selectable "Custom" (not possible for
    the locked Gold 200 controls).
- **Export:** JPEG defaults to 4:2:0 with optimized Huffman tables and progressive; export
  moves to a button away from the controls; the JPEG size is previewed before saving.
- **Branding:** a lion with light, tied to the Ljós name, as logo; a more creative font;
  icons instead of text where they fit; no unnecessary text (render time and the like).
- **Process:** when the owner is away, no stopping for questions; list them at the end.

## Added in the fourth session

- **Top bar:** crop and straighten centered in its empty middle; straighten is a button
  that enters a straighten mode with a much finer control and a fine grid. Auto
  straighten only if an algorithm is extremely reliable, otherwise not at all. Mask
  management moves to the top bar; a selected mask replaces the controls panel with its
  own controls until it is deselected or deleted. No monitor icon.
- **Crop:** proper system cursors over the handles (and over mask handles); a handle at
  the top that suggests straightening; no broken or choppy behavior when moving,
  touching borders, rotating or resizing (rewritten independently of the old code).
- **Panel:** fixed width (no resizing, no slider that resizes it); double-click on a
  control resets it; "White balance" written out instead of an icon, no lens icon;
  clearer wording than "Fringing"; Daylight, Tungsten and the like in the white balance
  menu only where they are physically exact, not approximations; a rectangle for the
  white balance eyedropper; an HSL eyedropper that picks the colors in a rectangle with
  a smooth Gaussian falloff (the advanced controls stay).
- **Preview:** the histogram follows every edit at any zoom and doesn't jump half a
  second later; zooming out shows the whole photo right away.
- **Gold 200:** a darker panel background with subtler grain; grain starts at 28.
- **Library:** no controls or filmstrip without a photo; the vertical wheel scrolls the
  filmstrip in both positions.
- **Export:** works with a single opened file; settings integrated in the app instead
  of a popup; a prompt before replacing an existing file.
- **Windows:** no console window behind the app; the executable has the Ljós icon.

## Added in the fifth session

- **Gold 200:** grain 53 and grain color 100 by default (the measured values), still
  editable. The editable controls come first; the locked ones follow below a rule with
  a lock icon that unlocks them all at once.
- **Sliders:** a drag starts from the current value wherever the track is pressed; the
  pointer hides and one mouse count moves the value by its smallest step. The number is
  not dragged, only clicked to type a value.
- **The slider always follows the mouse at once;** only the photo and the histogram may
  lag behind.
- **Vignette** goes from 0 up to a dark vignette only (no white vignette).
- **Lens corrections:** no distortion and vignetting amount sliders; the lens
  corrections and chromatic aberration checkboxes go below the lens.
- **Panel order:** white balance, tone, presence (texture, clarity…), sharpening and
  noise, effects, color grading, HSL, lens corrections.

## Added in the sixth session

- **White balance:** more presets, only light sources with a fixed, known color.
- **Panel:** nothing may overflow the controls panel on either side, ever.
- **Filmstrip** resizable within sensible limits.
- **Top bar** wraps into two rows when the window is too narrow, so nothing overlaps.
- **Tone sliders** move at about the temperature slider's pace, with decimals.
- **The film lock state** is saved in the `.xmp2` sidecar.
- **No logo** in the corner; a small indicator of the detected monitor color space, or a
  discreet warning when there is none.

## Added in the seventh session

- **Lens:** the lens menu has a fixed width and never sets the panel's width. A long
  name fades out at its end; hovering shows it whole. With Auto chosen, the menu shows
  "Auto" and, below it in light grey, the detected lens.
- **White balance:** one Daylight, plus other known kinds of light (fluorescent and the
  like) in place of the extra daylight variants.
- **Export:** a window centered over a darkened Ljós, the only thing that takes clicks,
  closed with an X; clicking the dark background does nothing. (Fixes the export panel
  closing for good after choosing PNG or TIFF.)
- **Export and move rejected:** one action in the export window moves the rejected
  photos into the Rejected folder and exports all the others, stated in as few words as
  possible. (Replaced in the tenth session: marks move photos on click.)

## Added in the ninth session

- **Auto exposure:** a percentile estimate with highlight protection: statistics of the
  whole frame, and a few small highlights never set the exposure.
- **Export window:** covers about 95 % of the window. The controls are on the right.
  On the left is a preview of the exported file, rendered and encoded with the chosen
  options, and zoomable to judge the quality. A filmstrip picks the photo the preview
  shows, one rendered at a time, at the bottom or the side like the main filmstrip,
  with a copy of its switch button in a corner.
- **JPEG options:**
  - quality 1–100, default 90, on a slider with finer control;
  - chroma subsampling as "Optimized color" (4:2:0, the default) or "Full color"
    (4:4:4);
  - baseline (the default) or progressive;
  - the jpegli encoder, if a comparison with mozjpeg shows it is worth it (it
    didn't: see docs/status.md, session 9 choices);
  - no ProPhoto RGB for JPEG;
  - an ICC v4 profile;
  - a sensible resolution tag;
  - no output sharpening, arithmetic coding or HDR.
- **Size:** two boxes, long and short edge in pixels, linked by the photo's shape and
  never above the full size.
- **File naming:** simple, effective, minimal, with no clutter.
- **Metadata:** every EXIF field of the raw, GPS included, goes into the export.
- **Filmstrip:** it keeps still while it is resized.

## Added in the tenth session

- **Loading:** opening a photo or a folder never freezes Ljós; a spinner shows while it
  loads.
- **Sliders:** a drag never takes the pointer outside the Ljós window.
- **Photo states:** to do, done (green check) or rejected (red cross), set from two
  buttons at the top left (or V and X) for the current photo or the selection. Marking
  moves the raw and its sidecars into `ljos-done/` or `ljos-rejected/` at once, so the
  states survive restarts; opening a folder reads both subfolders too. Files moved by
  hand while Ljós is open are followed.
- **Filter and counts:** above the filmstrip, how many photos are in each state, and a
  filter to show only one state.
- **Selection:** Ctrl and Shift clicks in the filmstrip select several photos, with "k
  of n selected" in small text; marks, presets, paste and export act on them.
- **Presets on many photos:** Reset, Auto or Kodak Gold 200 on every photo shown or on
  the selection, after a confirmation, in the background.
- **Export:** only photos marked done are exported together, with a short note saying
  how many are left to do or rejected; no more moving on export.
- **Crop and straighten:** a rotation cursor on the rotate area; the grid keeps its
  number of rows and columns; the straighten ruler is at the top.
- **Histogram:** Camera Raw's clipping indicators in its top corners.
- **Filmstrip:** no dot on edited photos.
- **Top bar:** the right-hand buttons together, the monitor profile to their left.
- **Testing:** light by default (CLAUDE.md, "Testing is light by default").

## Added in the eleventh session

- **Perspective:** like Camera Raw's and Lightroom's, with only the guided mode: draw
  the lines that should be straight, two vertical and two horizontal.
- **Speckles:** a slider that removes salt-and-pepper noise, off unless set by hand,
  with a method chosen after some research.
- **Shadow cast:** in the same section, a slider against the magenta tint the owner's
  D3200 leaves in the dark areas of night photos, which also helps other cameras with
  the same problem.

## Added in the twelfth session

- **Crop and straighten grid:** 50 % more lines while turning.
- **Crop tool:** only the knob turns the photo; a drag outside the crop box does
  nothing. The rotation cursor shows over the knob.
- **Perspective tool:** opens with example lines already on the photo, to show how it
  works; vertical and horizontal lines have different colors. No preview of the
  corrected frame in the tool: the correction and its crop show when it closes.
- **Filmstrip:** on the left by default, on the first start.
- **Reframe marks:** a crop-and-turn badge on the thumbnails of photos with a crop,
  straighten or perspective, and a faint mark on each of those tools in the top bar
  when the open photo uses it.
- **Geometry reset** in the top bar also clears the perspective.
- **Selection count** only when more than one photo is selected.
- **Clipping display:** clearly visible when the histogram's clipping views are on.

## Added in the fourteenth session

- **Start screen:** the recently opened files and folders, newest first, next to two
  modest buttons in the middle (open a folder, open files); something that no longer
  exists is handled. No logo.
- **Crop and straighten:** no flicker while panel settings change.
- **Export window:** smooth on low-power machines (MacBook Air M1) while it processes.
- **Logo:** the new lion everywhere, the Store package and the installers alike.
