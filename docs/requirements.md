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
