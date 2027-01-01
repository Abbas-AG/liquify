
precision highp float;

#define UNIFORMARRAY_SIZE 20

#define TAU 6.28318530717958647692528676655900577

uniform vec4 frag[UNIFORMARRAY_SIZE];

#define scissorMat mat3(frag[0].xyz, frag[1].xyz, frag[2].xyz)
#define paintMat mat3(frag[3].xyz, frag[4].xyz, frag[5].xyz)
#define innerCol frag[6]
#define outerCol frag[7]
#define scissorExt frag[8].xy
#define scissorScale frag[8].zw
#define extent frag[9].xy
#define radius frag[9].z
#define feather frag[9].w
#define strokeMult frag[10].x
#define strokeThr frag[10].y
#define texType int(frag[10].z)
#define shaderType int(frag[10].w)
#define glyphTextureType int(frag[11].x)
#define imageBlurFilterDirection frag[11].yz
#define imageBlurFilterSigma frag[11].w
#define imageBlurFilterCoeff frag[12].xyz
#define scissorRadius frag[12].w
#define conicStartAngle frag[13].x
#define clipInner frag[13].zw
#define clipLinear frag[14]
#define clipOffset frag[15].xy
#define clipOuter frag[15].zw
// An image paint's transfer (0 none, 1 to sRGB, 2 to linearRGB) in the paint
// matrix's first column's w, which no image paint reads.
#define imageTransfer int(frag[3].w)
// Whether a two-stop gradient's endpoints arrive premultiplied (1) or straight (0),
// see GRADIENT_PREMULTIPLIED_INDEX.
#define gradientPremultiplied frag[4].w

uniform sampler2D tex;
uniform sampler2D glyphtex;
uniform sampler2D cliptex;
uniform vec2 viewSize;

varying vec2 ftcoord;
varying vec2 fpos;

 #define SHADER_TYPE_FillGradient 0
 #define SHADER_TYPE_FillImage 1
 #define SHADER_TYPE_Stencil 2
 #define SHADER_TYPE_FillImageGradient 3
 #define SHADER_TYPE_FilterImage 4
 #define SHADER_TYPE_FillColor 5
 #define SHADER_TYPE_TextureCopyUnclipped 6
 #define SHADER_TYPE_FillGradientConic 8
 #define SHADER_TYPE_FillImageGradientConic 9
 #define SHADER_TYPE_FilterImageColorMatrix 10
 #define SHADER_TYPE_FillGradientTwoPointRadial 11
 #define SHADER_TYPE_FillImageGradientTwoPointRadial 12
 #define SHADER_TYPE_FilterImageTurbulence 13
 #define SHADER_TYPE_FilterImageTransfer 14
 #define SHADER_TYPE_FilterImageBlend 15
 #define SHADER_TYPE_FilterImageMorphology 16
 #define SHADER_TYPE_FilterImageOffset 17
 #define SHADER_TYPE_FillBlur 18
 #define SHADER_TYPE_FillGlass 19

float sdroundrect(vec2 pt, vec2 ext, float rad) {
    vec2 ext2 = ext - vec2(rad,rad);
    vec2 d = abs(pt) - ext2;
    return min(max(d.x,d.y),0.0) + length(max(d,0.0)) - rad;
}

// Scissoring
float scissorMask(vec2 p) {
    if (scissorRadius > 0.0) {
        vec2 pt = (scissorMat * vec3(p,1.0)).xy;
        float distance = sdroundrect(pt, scissorExt, scissorRadius);
        return clamp(0.5 - distance * min(scissorScale.x, scissorScale.y), 0.0, 1.0);
    }

    vec2 sc = (abs((scissorMat * vec3(p,1.0)).xy) - scissorExt);
    sc = vec2(0.5,0.5) - sc * scissorScale;
    return clamp(sc.x,0.0,1.0) * clamp(sc.y,0.0,1.0);
}

#ifdef CLIP_MASK
// The clip taken as a coverage mask, in the programs of the draws under one:
// the texel under the fragment, of a mask that holds one for each pixel of
// the clip's bounds and nothing along its border - what a fragment past the
// mask reads. Where the mask's corner lies, the pixels it spans and what one
// of them is of its image, which is no smaller, are the halves of the
// scissor matrix's columns that the scissor does not read. An
// operation that coverage cannot bound takes the pixels the clip covers by
// half or more, whole.
float clipMaskCoverage(vec2 p) {
    vec2 at = clamp(p - frag[0].zw, vec2(0.5, 0.5), frag[1].zw - vec2(0.5, 0.5));
    float coverage = texture2D(cliptex, at * frag[2].zw).r;
    if (frag[13].y != 0.0) {
        if (coverage < 0.5) {
            discard;
        }
        return 1.0;
    }
    return coverage;
}
#endif

#ifdef CLIP_SHAPE
// The clip taken as a shape, in the programs of the draws under one:
// coverage of a box with elliptical corners, in a frame where one unit is
// one fringe width across each side. clipInner is where the corners'
// ellipses are centered and clipOuter the half extents plus half a fringe.
// Past a corner's center the distance is the first-order one to its ellipse,
// exact for a circle: k1 is one on the ellipse, and its gradient in device
// pixels is g along the frame's rows - unit vectors, at a right angle only
// without a skew. A box with square corners has their centers out of reach.
float clipMask(vec2 p) {
    vec2 at = vec2(dot(clipLinear.xy, p), dot(clipLinear.zw, p)) + clipOffset;
    vec2 reach = abs(at);
    vec2 corner = reach - clipInner;
    if (corner.x > 0.0 && corner.y > 0.0) {
        vec2 radii = clipOuter - vec2(0.5, 0.5) - clipInner;
        vec2 k = corner / radii;
        float k1 = length(k);
        vec2 g = k / radii;
        float lean = dot(clipLinear.xy, clipLinear.zw) * sign(at.x) * sign(at.y);
        return clamp(0.5 - (k1 - 1.0) * k1 / sqrt(dot(g, g) + 2.0 * g.x * g.y * lean), 0.0, 1.0);
    }
    vec2 cover = clamp(clipOuter - reach, 0.0, 1.0);
    return cover.x * cover.y;
}
#endif

#ifdef EDGE_AA
// Stroke - from [0..1] to clipped pyramid, where the slope is 1px.
float strokeMask() {
    return min(1.0, (1.0-abs(ftcoord.x*2.0-1.0))*strokeMult) * min(1.0, ftcoord.y);
    // Using this smoothstep preduces maybe better results when combined with fringe_width of 2, but it may look blurrier
    // maybe this should be controlled via flag
    //return smoothstep(0.0, 1.0, (1.0-abs(ftcoord.x*2.0-1.0))*strokeMult) * smoothstep(0.0, 1.0, ftcoord.y);
}
#endif

// Interleaved gradient noise (Jimenez 2014): a cheap, deterministic, screen-space
// ordered dither. Offsetting the gradient colour by up to +/-0.5 of an 8-bit step
// before the framebuffer quantizes it spreads the rounding spatially, breaking up
// the banding that appears between close colours over a large gradient (issue
// femtovg/femtovg#239). The offset is sub-LSB, so solid regions are unaffected and
// the Unorm write clamps it away at the 0.0/1.0 extremes.
float ditherNoise(vec2 p) {
    return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}
vec4 ditherGradient(vec4 color) {
    float d = (ditherNoise(gl_FragCoord.xy) - 0.5) / 255.0;
    return vec4(color.rgb + d, color.a);
}

// Premultiplies a two-stop gradient's mixed color, unless its endpoints arrive
// premultiplied, and clamps the color channels to [0, alpha], which the dither
// can step outside.
vec4 premultiplyGradient(vec4 color) {
    vec3 rgb = clamp(color.rgb * max(color.a, gradientPremultiplied), vec3(0.0), vec3(color.a));
    return vec4(rgb, color.a);
}

vec4 renderGradient() {
    // Calculate gradient color using box gradient
    vec2 pt = (paintMat * vec3(fpos, 1.0)).xy;

    float d = clamp((sdroundrect(pt, extent, radius) + feather*0.5) / feather, 0.0, 1.0);
    vec4 color = ditherGradient(mix(innerCol,outerCol,d));
    return premultiplyGradient(color);
}

// Where a gradient LUT is sampled for position `d`. Texel i holds the color
// at i / 255, so map d = 0 and d = 1 onto the end texels' centres: the pads
// then get the exact stop colors instead of a blend with the next texel.
vec2 lutCoord(float d) {
    return vec2(d * (255.0 / 256.0) + 0.5 / 256.0, 0.0);
}

// Image-based Gradient; sample a texture using the gradient position.
vec4 renderImageGradient() {
    // Calculate gradient color using box gradient
    vec2 pt = (paintMat * vec3(fpos, 1.0)).xy;

    float d = clamp((sdroundrect(pt, extent, radius) + feather*0.5) / feather, 0.0, 1.0);
    return ditherGradient(texture2D(tex, lutCoord(d)));
}

float conicAngleFraction() {
    vec2 pt = (paintMat * vec3(fpos, 1.0)).xy;
    // Measure the angle clockwise from the positive x axis. In the gradient's
    // local space (y points down on screen), atan(pt.y, pt.x) increases in the
    // clockwise direction, so offset 0 sits at 3 o'clock and the ramp proceeds
    // clockwise, matching Canvas 2D createConicGradient. fract() wraps the angle
    // into [0, 1) for negative or large start angles.
    return fract((atan(pt.y, pt.x) - conicStartAngle) / TAU);
}

vec4 renderGradientConic() {
    float d = conicAngleFraction();
    vec4 color = ditherGradient(mix(innerCol,outerCol,d));
    return premultiplyGradient(color);
}

vec4 renderImageGradientConic() {
    float d = conicAngleFraction();
    return ditherGradient(texture2D(tex, lutCoord(d)));
}

// Two-point (independently centered) radial gradient: the general Canvas
// createRadialGradient(x0,y0,r0, x1,y1,r1). paintMat places the start circle at
// the origin, so in local space the start circle is (0,0) radius r0 and the end
// circle is `extent` away with radius r0 + dr (dr in feather). For a fragment pt
// we solve for the interpolation offset t where |pt - t*cd| = r0 + t*dr, i.e.
// a*t^2 - 2b*t + c = 0. `covered` reports whether any interpolated circle with a
// non-negative radius reaches the fragment; uncovered fragments are transparent.
float radialTwoPointT(out bool covered) {
    vec2 pt = (paintMat * vec3(fpos, 1.0)).xy;
    vec2 cd = extent;    // end circle center relative to start
    float r0 = radius;
    float dr = feather;  // r1 - r0
    float a = dot(cd, cd) - dr * dr;
    float b = dot(pt, cd) + r0 * dr;
    float c = dot(pt, pt) - r0 * r0;
    covered = false;
    float t = 0.0;
    // `a` is a squared length, so how close to zero it counts as depends on the
    // size of the shape: the same geometry scaled up scales `a` with the square
    // of the scale factor. Comparing it against a fixed constant would treat a
    // focal point sitting on the end circle as a cone in one scene and as a
    // degenerate in another. Measure it against the terms it came from instead,
    // which also folds in the case where both are zero and the circles coincide.
    float a_scale = max(dot(cd, cd), dr * dr);
    if (a_scale == 0.0) {
        // The two circles are the same circle. There is no sweep to walk, so
        // the whole plane takes the far end of the ramp. The Canvas algorithm
        // says to paint nothing here, but SVG resolved the opposite and its
        // test suite asserts the gradient is drawn, so follow SVG.
        t = 1.0;
        covered = true;
    } else if (abs(a) <= 1e-4 * a_scale) {
        // Degenerate cone (|cd| == |dr|): the quadratic collapses to the linear
        // equation -2b*t + c = 0. This is exactly the case where the end center
        // sits on the start circle, common in focal-style gradients.
        if (abs(b) > 1e-6) {
            t = c / (2.0 * b);
            covered = (r0 + t * dr >= 0.0);
        }
    } else {
        float disc = b * b - a * c;
        // When one circle strictly contains the other (a < 0), every fragment
        // is on some interpolated circle and the discriminant is never really
        // negative: at the focal point it is mathematically zero and rounds
        // just below, which would punch a hole exactly where the first stop
        // belongs. So a negative discriminant only counts as a miss for a > 0.
        if (a < 0.0 || disc >= 0.0) {
            float s = sqrt(max(disc, 0.0));
            // One reciprocal, two roots (a is guaranteed away from zero here).
            float inv_a = 1.0 / a;
            float root_a = (b - s) * inv_a;
            float root_b = (b + s) * inv_a;
            float t_lo = min(root_a, root_b);
            float t_hi = max(root_a, root_b);
            // Canvas draws circles from the largest offset toward the smallest and
            // does not overpaint, so the largest offset whose interpolated circle
            // has a non-negative radius is the one that claims the fragment.
            if (r0 + t_hi * dr >= 0.0) {
                t = t_hi;
                covered = true;
            } else if (r0 + t_lo * dr >= 0.0) {
                t = t_lo;
                covered = true;
            }
        }
    }
    return clamp(t, 0.0, 1.0);
}

vec4 renderGradientTwoPointRadial() {
    bool covered;
    float d = radialTwoPointT(covered);
    if (!covered) return vec4(0.0);
    vec4 color = ditherGradient(mix(innerCol, outerCol, d));
    return premultiplyGradient(color);
}

vec4 renderImageGradientTwoPointRadial() {
    bool covered;
    float d = radialTwoPointT(covered);
    if (!covered) return vec4(0.0);
    return ditherGradient(texture2D(tex, lutCoord(d)));
}

// The sRGB transfer curve (IEC 61966-2-1) on a premultiplied color, run on
// the unpremultiplied color, alpha untouched: to sRGB when toSrgb, else to
// linearRGB.
vec4 transferColor(vec4 c, bool toSrgb) {
    if (c.a > 0.0) {
        c.rgb /= c.a;
    }
    vec3 x = clamp(c.rgb, 0.0, 1.0);
    vec3 y;
    if (toSrgb) {
        // mix evaluates both sides: keep pow off 0, where an exp2(log2) under fast math can give a NaN that
        // mix carries even at weight 0. The clamp only touches the side step leaves out.
        y = mix(x * 12.92, 1.055 * pow(max(x, vec3(0.0031308)), vec3(1.0 / 2.4)) - 0.055, step(0.0031308, x));
    } else {
        y = mix(x / 12.92, pow((x + 0.055) / 1.055, vec3(2.4)), step(0.04045, x));
    }
    return vec4(y * c.a, c.a);
}

// A sampled image texel as the paint uses it: premultiplied, converted by
// the paint's transfer if it has one - rounded to 8 bits, as the transfer's
// pass stores its result - then tinted.
vec4 paintTexel(vec4 color) {
    if (texType == 1) color = vec4(color.xyz * color.w, color.w);
    if (texType == 2) color = vec4(color.x);
    // LIQUIFY-PATCH: an alpha mask (Paint::image_colorized) is the tint
    // wherever the image is opaque.
    if (texType == 3) color = vec4(color.w);
    if (imageTransfer != 0) color = floor(transferColor(color, imageTransfer == 1) * 255.0 + 0.5) / 255.0;
    // Apply color tint and alpha.
    return color * innerCol;
}

vec4 renderImage() {
    // Calculate color from texture
    vec2 pt = (paintMat * vec3(fpos, 1.0)).xy / extent;

    // Half a level toward the larger mip: browsers minify sharper than plain
    // trilinear (Chromium samples the larger level, Firefox downsamples
    // directly); no effect without mipmaps or under magnification.
    return paintTexel(texture2D(tex, pt, -0.5));
}

vec4 renderPlainTextureCopy() {
    return paintTexel(texture2D(tex, ftcoord, -0.5));
}

// A blur tap, premultiplied: a straight-alpha source is converted per tap,
// so the sum is a sum of premultiplied colors as the blur's definition
// wants (converting the sum afterwards squared any alpha the taps lost). A
// tap beyond the image reads transparent, as a filter's input is beyond its
// edge in SVG and Canvas 2D, instead of the edge texel clamped outward; its
// weight stays in the sum, so an edge fades. A blur's own draws clamp to the
// edge instead: their reach and a fill's fringe pass the source's edges.
// With `radius` set, the tap reads the source's alpha alone, (0, 0, 0, a):
// an alpha-only color matrix fused into the filter's first draw.
vec4 blurTap(vec2 pos) {
    vec2 uv = pos / extent;
#if SELECT_SHADER == SHADER_TYPE_FillBlur
    vec2 inside = vec2(1.0);
#else
    vec2 inside = step(vec2(0.0), uv) * step(uv, vec2(1.0));
#endif
    vec4 color = texture2D(tex, uv);
    if (texType == 1) color = vec4(color.xyz * color.w, color.w);
    if (radius > 0.5) color = vec4(0.0, 0.0, 0.0, color.w);
    return color * inside.x * inside.y;
}

// Defined in filters.glsl: the color matrix in the parameter slots applied
// to a premultiplied color.
vec4 colorMatrixOn(vec4 premultiplied);

// The Gaussian along imageBlurFilterDirection, centered on `center` in
// source pixels.
vec4 blurAt(vec2 center) {
    float sampleCount = ceil(3.0 * imageBlurFilterSigma);

    vec3 gaussian_coeff = imageBlurFilterCoeff;

    vec4 color_sum = blurTap(center) * gaussian_coeff.x;
    float coefficient_sum = gaussian_coeff.x;
    gaussian_coeff.xy *= gaussian_coeff.yz;

    for (float i = 1.0; i <= 24.0; i += 1.) {
        // Work around GLES 2.0 limitation of only allowing constant loop indices by
        // breaking here. Each pass's sigma is bounded to 8 on the Rust side (a larger
        // blur is split into passes that compose to it) and the kernel reaches
        // +/-3*sigma, so the tap count never exceeds this 24-iteration bound.
        if (i >= sampleCount) {
            break;
        }
        color_sum += blurTap(center - i * imageBlurFilterDirection) * gaussian_coeff.x;
        color_sum += blurTap(center + i * imageBlurFilterDirection) * gaussian_coeff.x;
        coefficient_sum += 2.0 * gaussian_coeff.x;

        // Compute the coefficients incrementally:
        // https://developer.nvidia.com/gpugems/gpugems3/part-vi-gpu-computing/chapter-40-incremental-computation-gaussian
        gaussian_coeff.xy *= gaussian_coeff.yz;
    }

    return color_sum / coefficient_sum;
}

vec4 renderFilteredImage() {
    // The quad's texture coordinates say where in the source it samples.
    vec4 color = blurAt(ftcoord);

    // A color matrix fused into this second draw.
    if (feather > 0.5) color = colorMatrixOn(color);
    if (texType == 2) color = vec4(color.x);

    return color;
}

// A blur's draw as a fill: its texture coordinates carry the fill's fringe,
// so paintMat maps the fragment to where it samples.
vec4 renderFillBlur() {
    return blurAt((paintMat * vec3(fpos, 1.0)).xy) * innerCol.a;
}

// The filter passes, defined in filters.glsl.

#if SELECT_SHADER == SHADER_TYPE_FillGlass
// ---------------------------------------------------------------- Liquid Glass
// LIQUIFY-PATCH, see src/glass.rs. A port of Glass-HQ liquid-glass (MIT):
// the field and light of src/gpu/maps.wgsl, the filter graph of
// src/dom/material-graph.ts and lens-layers.ts, the specular of
// src/dom/specular.ts. Lengths named *Css are CSS pixels, the rest device
// pixels.
#define glassOrigin outerCol.xy
#define glassSize outerCol.zw
#define glassRadius radius
#define glassRefraction feather
#define glassSpecular imageBlurFilterDirection.x
#define glassLightAngle imageBlurFilterDirection.y
#define glassCss imageBlurFilterSigma
#define glassMaterial imageBlurFilterCoeff.x
#define glassDark imageBlurFilterCoeff.y
#define glassTinted imageBlurFilterCoeff.z

float glassSat(float x) { return clamp(x, 0.0, 1.0); }

// Signed distance to the continuous-corner outline of a box at `origin` of
// `size` with corner radius `rad` (negative inside) and the outward normal: a
// superellipse corner of box `a` and exponent `n`, as glass_corner() in
// src/glass.rs computes them.
vec3 glassBoxField(vec2 p, vec2 origin, vec2 size, float rad) {
    vec2 b = size * 0.5;
    vec2 c = p - origin - b;
    float halfMin = min(b.x, b.y);
    float r = clamp(rad, 0.0, halfMin);
    vec2 s = vec2(c.x < 0.0 ? -1.0 : 1.0, c.y < 0.0 ? -1.0 : 1.0);
    float a = r > 0.001 ? min(1.8125 * r, halfMin) : 0.0;
    vec2 q = abs(c) - (b - vec2(a));
    if (a > 0.001 && q.x > 0.0 && q.y > 0.0) {
        float t = glassSat((a / r - 1.0) / 0.8125);
        float n = 2.0 + 1.9330 * t;
        vec2 u = q / a;
        float l = pow(pow(u.x, n) + pow(u.y, n), 1.0 / n);
        vec2 g = pow(u / max(l, 1e-5), vec2(n - 1.0));
        float gl = max(length(g), 1e-5);
        return vec3((l - 1.0) * a / gl, s * g / gl);
    }
    float d = max(q.x, q.y) - a;
    vec2 normal = q.x > q.y ? vec2(s.x, 0.0) : vec2(0.0, s.y);
    return vec3(d, normal);
}

// LIQUIFY-PATCH (0.4): glass shapes flowing together (see Glass::union).
#define glassUnionA frag[16]
#define glassUnionB frag[17]
#define glassUnionRadii frag[18].xy
#define glassUnionBlend frag[18].z
#define glassUnionMode frag[18].w
#define glassUnionBox frag[19]

// How much of the light here comes from shapes blending (1 in the middle of a neck): its
// concave curve would flip the side shade and specular sharply, so they soften there.
float glassNeck = 0.0;

// The smooth minimum of two fields (a polynomial smin of width k): the outline
// rounds into a neck where they come within k of each other. Its gradient is
// exactly the two normals mixed by the same weight.
vec3 glassMerge(vec3 a, vec3 b, float k) {
    float h = glassSat(0.5 + 0.5 * (b.x - a.x) / k);
    glassNeck = max(glassNeck, 4.0 * h * (1.0 - h));
    float d = mix(b.x, a.x, h) - k * h * (1.0 - h);
    vec2 n = mix(b.yz, a.yz, h);
    float l = length(n);
    return vec3(d, l > 1e-4 ? n / l : a.yz);
}

vec3 glassField(vec2 p) {
    vec3 f = glassBoxField(p, glassOrigin, glassSize, glassRadius);
    if (glassUnionMode > 0.5) {
        float k = max(glassUnionBlend, 1e-3);
        if (glassUnionA.z > 0.0) f = glassMerge(f, glassBoxField(p, glassUnionA.xy, glassUnionA.zw, glassUnionRadii.x), k);
        if (glassUnionB.z > 0.0) f = glassMerge(f, glassBoxField(p, glassUnionB.xy, glassUnionB.zw, glassUnionRadii.y), k);
    }
    return f;
}

vec4 glassTap(sampler2D image, vec2 devicePos) {
    return texture2D(image, (paintMat * vec3(devicePos, 1.0)).xy / extent);
}

// The image slot: a scratch, or the copy of the screen (rows bottom-up).
vec4 glassTap0(vec2 devicePos) {
    if (texType == 7) {
        return texture2D(tex, vec2(devicePos.x / viewSize.x, 1.0 - devicePos.y / viewSize.y));
    }
    return glassTap(tex, devicePos);
}

// A wide blur from a blurred image: a ring of 6 taps at half the radius and
// 8 at the radius around the centre, weighted as a Gaussian of that width.
// Over a frost already 7 px wide the taps blend without seams.
vec4 glassRing(sampler2D image, vec2 at, float r) {
    vec4 sum = glassTap(image, at) * 0.20;
    for (int i = 0; i < 6; i++) {
        float a = float(i) * 1.0471976 + 0.2617994;
        sum += glassTap(image, at + 0.5 * r * vec2(cos(a), sin(a))) * (0.40 / 6.0);
    }
    for (int i = 0; i < 8; i++) {
        float a = float(i) * 0.7853982;
        sum += glassTap(image, at + r * vec2(cos(a), sin(a))) * (0.40 / 8.0);
    }
    return sum;
}

vec3 glassUnpremultiply(vec4 c) {
    return c.a > 0.0 ? clamp(c.rgb / c.a, 0.0, 1.0) : vec3(0.0);
}

// feColorMatrix type="saturate".
vec3 glassSaturate(vec3 c, float amount) {
    mat3 m = mat3(
        0.213 + 0.787 * amount, 0.213 - 0.213 * amount, 0.213 - 0.213 * amount,
        0.715 - 0.715 * amount, 0.715 + 0.285 * amount, 0.715 - 0.715 * amount,
        0.072 - 0.072 * amount, 0.072 - 0.072 * amount, 0.072 + 0.928 * amount);
    return clamp(m * c, 0.0, 1.0);
}

vec4 renderGlass() {
    float alpha = innerCol.a;
    float dark = glassDark;
    float material = glassMaterial;

    // The ring's radius, carried in the stroke threshold (see glass.rs).
    float ring = -1.0 - strokeThr;

    // Progressive blur: sharp, to the blurred level, to that level widened
    // by the ring toward the strongest edge.
    // LIQUIFY-PATCH: rim glass (5) is Clear glass reading no backdrop.
    bool rimOnly = material > 4.5 && material < 5.5;
    if (material > 2.5 && material < 4.5) {
        float y = (fpos.y - glassOrigin.y) / max(glassSize.y, 1.0);
        float strength = glassSat(material > 3.5 ? y : 1.0 - y);
        strength = strength * strength * (3.0 - 2.0 * strength);
        vec4 sharp = glassTap0(fpos);
        vec4 mid = glassTap(glyphtex, fpos);
        vec4 color = strength < 0.5 ? mix(sharp, mid, strength / 0.5) : mix(mid, glassRing(glyphtex, fpos, ring), (strength - 0.5) / 0.5);
        return color * alpha;
    }

    // LIQUIFY-PATCH: the themes' filters (GlassMaterial::Paper, Tube, RedOnly).
    if (material > 5.5) {
        vec4 seen = glassTap0(fpos);
        vec3 c = glassUnpremultiply(seen);
        // Marked to be left as it is (alpha 253, see blur_backdrop in Slint's renderer).
        if (abs(seen.a * 255.0 - 253.0) < 0.5) return vec4(c, 1.0) * alpha;
        float lum = dot(c, vec3(0.299, 0.587, 0.114));
        if (material < 6.5) {
            // Sixteen greys; a value between two becomes a pattern of both (Bayer 4 x 4).
            vec2 q = mod(floor(gl_FragCoord.xy), 4.0);
            vec2 h = floor(q * 0.5);
            vec2 l = q - 2.0 * h;
            float b = (4.0 * mod(2.0 * l.x + 3.0 * l.y, 4.0) + mod(2.0 * h.x + 3.0 * h.y, 4.0) + 0.5) / 16.0;
            c = vec3(floor(lum * 15.0 + 0.02 + b * 0.96) / 15.0);
        } else if (material < 7.5) {
            float px = max(glassCss, 1.0);
            float side = dot(glassUnpremultiply(glassTap0(fpos + vec2(1.4 * px, 0.0))) + glassUnpremultiply(glassTap0(fpos - vec2(1.4 * px, 0.0))), vec3(0.150, 0.293, 0.057));
            float lit = max(lum, mix(lum, side, 0.45));
            float line = mod(floor(gl_FragCoord.y / px), 3.0) < 1.0 ? 0.84 : 1.0;
            vec2 at01 = (fpos - glassOrigin) / max(glassSize, vec2(1.0)) - 0.5;
            float shade = 1.0 - 0.55 * dot(at01, at01);
            c = innerCol.rgb * (0.035 + lit * 0.965);
            c = (c + vec3(1.0) * pow(lit, 5.0) * 0.35) * line * shade;
        } else {
            float red = c.r - max(c.g, c.b);
            float keep = smoothstep(0.22, 0.42, red) * (1.0 - smoothstep(0.03, 0.12, abs(c.g - c.b)));
            c = mix(vec3(lum), c, keep);
        }
        return vec4(clamp(c, 0.0, 1.0) * seen.a, seen.a) * alpha;
    }

    vec3 field = glassField(fpos);
    float d = field.x;
    vec2 n = field.yz;
    // A union is filled as its bounding box: its own field says what it covers.
    float cover = glassUnionMode > 0.5 ? glassSat(0.5 - d) : 1.0;
    if (glassUnionMode > 1.5) return vec4(0.0, 0.0, 0.0, alpha * cover);
    if (cover <= 0.0) return vec4(0.0);
    float css = max(glassCss, 1e-3);
    float dc = d / css;
    float aa = 1.0 / css;

    // Refraction: a convex bevel 20 CSS px deep pulls the backdrop inward
    // along the normal, all the way at the rim.
    float depth = glassSat(-dc * 0.05);
    float edge = 1.0 - glassSat(sqrt((2.0 - depth) * depth));
    vec2 at = fpos - glassRefraction * n * edge;
    // LIQUIFY-PATCH (5.2) dispersion: toward the rim red bends a little less
    // and blue a little more than green, the faint prismatic fringe real
    // glass edges show. Two more taps, only where the bevel bends light.
    vec2 fringe = glassRefraction * n * edge * 0.07;
    bool dispersive = edge > 0.02;

    vec4 backdrop;
    if (rimOnly) {
        // Rim: a faint veil, which the overlays below light, drawn over what
        // is there; tinted, an opaque body of the pigment as a tinted lens
        // over a mid-tone shows.
        backdrop = glassTinted > 0.5 ? vec4(vec3(0.25), 1.0) : vec4(vec3(1.0), dark > 0.5 ? 0.05 : 0.09);
    } else if (material > 1.5) {
        // Regular: the frost lightened (darkened in dark appearance) by the
        // wider fill blur, then mixed back.
        vec4 frost = glassTap(tex, at);
        if (dispersive) {
            frost = vec4(glassTap(tex, at + fringe).r, frost.g, glassTap(tex, at - fringe).b, frost.a);
        }
        vec4 fill = glassRing(tex, at, ring);
        vec3 f = glassUnpremultiply(frost);
        vec3 w = glassUnpremultiply(fill);
        vec3 blend = dark > 0.5 ? min(f, w) : max(f, w);
        float k = dark > 0.5 ? 0.65 : 0.34;
        vec3 rgb = k * blend + (1.0 - k) * f;
        // Tone curve then chroma.
        vec4 tone = dark > 0.5 ? vec4(0.105, 0.83, -0.2091, 1.0648) : vec4(0.36, 0.67, -0.1113, 1.1031);
        float tw = dark > 0.5 ? 0.9 : 0.8;
        vec3 toned = tone.x + tone.y * rgb + tone.z * rgb * rgb;
        rgb = glassSaturate(tw * toned + (1.0 - tw) * rgb, tone.w);
        // LIQUIFY-PATCH (0.5.3) white covers under dark glass: its brightest part rolls off
        // toward a mid grey, so white labels stay readable on it (about 4:1, it was 2:1).
        float lum = dot(rgb, vec3(0.213, 0.715, 0.072));
        if (dark > 0.5 && lum > 0.3) rgb *= (0.5 - 0.2 * exp((0.3 - lum) / 0.2)) / lum;
        backdrop = vec4(rgb, frost.a);
    } else {
        vec4 sharp = glassTap0(at);
        if (dispersive) {
            sharp = vec4(glassTap0(at + fringe).r, sharp.g, glassTap0(at - fringe).b, sharp.a);
        }
        vec3 v = glassUnpremultiply(sharp);
        float lift = dark > 0.5 ? 0.15 : 0.18;
        float roll = dark > 0.5 ? 0.2 : 0.0;
        vec3 inv = 1.0 - v;
        vec3 tone = v + lift * inv * inv * inv - roll * v * v * v;
        vec3 veil = dark > 0.5 ? 0.38 * v + 0.2 : 0.78 * v + 0.26;
        float vw = dark > 0.5 ? 0.14 : 0.06;
        backdrop = vec4(clamp((1.0 - vw) * tone + vw * veil, 0.0, 1.0), sharp.a);
    }

    // Colored glass transmits luminance through the pigment.
    if (glassTinted > 0.5) {
        float body = (material > 1.5 && !rimOnly) ? 0.78 : 0.68;
        float lum = dot(backdrop.rgb, vec3(0.213, 0.715, 0.072));
        backdrop.rgb = innerCol.rgb * (body + (1.0 - body) * lum);
        backdrop.a = body + (1.0 - body) * backdrop.a;
    }
    vec4 glass = vec4(backdrop.rgb * backdrop.a, backdrop.a);

    // Rim: light along the top and bottom, a soft shade at the sides.
    float spread = 1.08;
    float directional = pow(glassSat((abs(n.y) - cos(spread)) / (1.0 - cos(spread))), 1.25);
    float diffuseDir = pow(glassSat((abs(n.y) - cos(spread * 0.65)) / (1.0 - cos(spread * 0.65))), 1.25);
    float stroke = glassSat((dc + 0.9) / aa + 0.5) * glassSat(0.5 - dc / aa);
    float spec = directional * stroke * (1.0 - 0.5 * glassNeck);
    spec = spec / (1.0 + 0.5 * (1.0 - spec));
    float inside = glassSat(0.5 - dc / aa);
    float diffuse = diffuseDir * 0.18 * pow(1.0 - glassSat(-dc / 4.5), 2.0) * inside;
    float highlight = glassSat(spec * mix(1.0, 0.82, dark) + diffuse * mix(1.0, 0.40, dark));
    float adjusted = dc - 0.5;
    float falloff = 1.0 - glassSat(-adjusted / 0.5);
    float ramp = mix(falloff > 0.0 ? 1.0 : 0.0, falloff, 0.75);
    float outline = ramp * glassSat((adjusted + 0.5) / aa + 0.5) * glassSat(-adjusted / aa + 0.5);
    float sideSpread = 0.98;
    vec2 weights = clamp((vec2(n.x, -n.x) - cos(sideSpread)) / (1.0 - cos(sideSpread)), 0.0, 1.0) * outline;
    float shade = dot(weights / (vec2(1.0) + 0.4 * (vec2(1.0) - weights)), vec2(1.0)) * mix(0.48, 0.60, dark) * (1.0 - 0.85 * glassNeck);
    float overlayAlpha = highlight + shade * (1.0 - highlight);
    vec3 light = vec3(mix(1.0, 0.82, dark) * highlight);
    if (glassTinted > 0.5) light *= (0.45 + 0.55 * innerCol.rgb) / mix(1.0, 0.82, dark);
    glass = vec4(glass.rgb * (1.0 - overlayAlpha) + light, glass.a * (1.0 - overlayAlpha) + overlayAlpha);

    // Glow: interactive glass lights from within, beneath the pointer.
    float glowStrength = frag[5].w;
    if (glowStrength > 0.0) {
        float reachPx = max(conicStartAngle, 1.0);
        float g = glowStrength * mix(0.3, 0.16, dark) * glassSat(1.0 - length(fpos - vec2(frag[3].w, frag[4].w)) / reachPx);
        glass = vec4(glass.rgb * (1.0 - g) + vec3(g) * glass.a, glass.a);
    }

    // Specular: two equal highlights on the rim, on the axis of the light.
    if (glassSpecular > 0.0) {
        vec2 axis = vec2(cos(glassLightAngle), sin(glassLightAngle));
        float v = abs(edge * dot(n, axis));
        float t = glassSat((v - 0.12) / 0.68);
        float lit = pow(t * t * (3.0 - 2.0 * t), 1.3) * glassSpecular * mix(1.0, 0.8, dark) * (1.0 - 0.7 * glassNeck);
        // LIQUIFY-PATCH (5.2) sheen: a broad, soft light across the body on
        // the side facing the light, so the surface reads as curved glass
        // rather than a flat pane. Strongest near the rim on that side.
        // (A union's light is laid out over the whole body.)
        vec2 bodyAt = glassUnionMode > 0.5 ? glassUnionBox.xy : glassOrigin;
        vec2 bodySize = glassUnionMode > 0.5 ? glassUnionBox.zw : glassSize;
        vec2 rel = (fpos - bodyAt - bodySize * 0.5) / max(bodySize * 0.5, vec2(1.0));
        float facing = glassSat(dot(rel, axis) * 0.55 + 0.45);
        float sheen = pow(facing, 3.0) * (0.35 + 0.65 * glassSat(length(rel))) * mix(0.075, 0.05, dark) * glassSpecular * inside;
        lit = glassSat(lit + sheen * (1.0 - lit));
        glass = vec4(glass.rgb * (1.0 - lit) + vec3(lit), glass.a * (1.0 - lit) + lit);
    }
    // LIQUIFY-PATCH (5.5) dither: the frost is a slow, dark gradient of the
    // backdrop; written straight to 8 bits it showed bands. Interleaved
    // gradient noise, ±0.75 of a level, breaks them up invisibly.
    float ign = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
    glass.rgb += (ign - 0.5) * (1.5 / 255.0) * glass.a;
    return glass * alpha * cover;
}
#endif

vec4 renderColorMatrix();
vec4 renderTurbulence();
vec4 renderTransfer();
vec4 renderBlend();
vec4 renderMorphology();
vec4 renderOffset();

void main(void) {
    vec4 result;

#ifdef EDGE_AA
    float strokeAlpha = 1.0;
#if SELECT_SHADER != 6
    strokeAlpha = strokeMask();
    if (strokeAlpha < strokeThr) discard;
#endif
#else
    float strokeAlpha = 1.0;
#endif

#if SELECT_SHADER == SHADER_TYPE_FillGradient
    // Gradient
    result = renderGradient();
#elif SELECT_SHADER == SHADER_TYPE_FillImageGradient
    // Image-based Gradient; sample a texture using the gradient position.
    result = renderImageGradient();
#elif SELECT_SHADER == SHADER_TYPE_FillImage
    // Image
    result = renderImage();
#elif SELECT_SHADER == SHADER_TYPE_FillColor
    // Plain color fill
    result = innerCol;
#elif SELECT_SHADER == SHADER_TYPE_TextureCopyUnclipped
    // Plain texture copy, unclipped
    gl_FragColor = renderPlainTextureCopy();
    return;
#elif SELECT_SHADER == SHADER_TYPE_Stencil
    // Stencil fill
    result = vec4(1,1,1,1);
#elif SELECT_SHADER == SHADER_TYPE_FilterImage
    // Filter Image
    result = renderFilteredImage();
#elif SELECT_SHADER == SHADER_TYPE_FillGradientConic
    result = renderGradientConic();
#elif SELECT_SHADER == SHADER_TYPE_FillImageGradientConic
    result = renderImageGradientConic();
#elif SELECT_SHADER == SHADER_TYPE_FilterImageColorMatrix
    result = renderColorMatrix();
#elif SELECT_SHADER == SHADER_TYPE_FillGradientTwoPointRadial
    result = renderGradientTwoPointRadial();
#elif SELECT_SHADER == SHADER_TYPE_FillImageGradientTwoPointRadial
    result = renderImageGradientTwoPointRadial();
#elif SELECT_SHADER == SHADER_TYPE_FilterImageTurbulence
    result = renderTurbulence();
#elif SELECT_SHADER == SHADER_TYPE_FilterImageTransfer
    result = renderTransfer();
#elif SELECT_SHADER == SHADER_TYPE_FilterImageBlend
    result = renderBlend();
#elif SELECT_SHADER == SHADER_TYPE_FilterImageMorphology
    result = renderMorphology();
#elif SELECT_SHADER == SHADER_TYPE_FilterImageOffset
    result = renderOffset();
#elif SELECT_SHADER == SHADER_TYPE_FillBlur
    result = renderFillBlur();
#elif SELECT_SHADER == SHADER_TYPE_FillGlass
    result = renderGlass();
#else
#error A shader variant must be selected with the SELECT_SHADER pre-processor variable
#endif

    float scissor = scissorMask(fpos);
#ifdef CLIP_SHAPE
    scissor *= clipMask(fpos);
#endif
#ifdef CLIP_MASK
    scissor *= clipMaskCoverage(fpos);
#endif

#ifdef ENABLE_GLYPH_TEXTURE
#if SELECT_SHADER != SHADER_TYPE_FilterImageBlend
    // Textured tris
    vec4 mask = texture2D(glyphtex, ftcoord);

    if (glyphTextureType == 1) {
        mask = vec4(mask.x);
    } else {
        result = vec4(1, 1, 1, 1);
        mask = vec4(mask.xyz * mask.w, mask.w);
    }

    mask *= scissor;
    result *= mask;
#endif
#else
#if SELECT_SHADER != SHADER_TYPE_Stencil && SELECT_SHADER != SHADER_TYPE_FilterImage && SELECT_SHADER != SHADER_TYPE_FilterImageColorMatrix && SELECT_SHADER != SHADER_TYPE_FilterImageTurbulence && SELECT_SHADER != SHADER_TYPE_FilterImageTransfer && SELECT_SHADER != SHADER_TYPE_FilterImageMorphology && SELECT_SHADER != SHADER_TYPE_FilterImageOffset
        // Not stencil fill
        // Combine alpha
        result *= strokeAlpha * scissor;
#endif
#endif

    gl_FragColor = result;
}
