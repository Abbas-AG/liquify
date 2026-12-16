package io.github.abbas_ag.liquify;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Matrix;
import android.graphics.SurfaceTexture;
import android.graphics.drawable.GradientDrawable;
import android.hardware.Camera;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.HandlerThread;
import android.provider.Settings;
import android.util.Log;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.Surface;
import android.view.TextureView;
import android.view.View;
import android.widget.FrameLayout;
import android.widget.TextView;
import com.google.zxing.BarcodeFormat;
import com.google.zxing.Binarizer;
import com.google.zxing.BinaryBitmap;
import com.google.zxing.DecodeHintType;
import com.google.zxing.PlanarYUVLuminanceSource;
import com.google.zxing.ReaderException;
import com.google.zxing.common.GlobalHistogramBinarizer;
import com.google.zxing.common.HybridBinarizer;
import com.google.zxing.qrcode.QRCodeReader;
import java.util.Collections;
import java.util.EnumMap;
import java.util.List;
import java.util.Map;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * "Scan the code on your computer": the camera, on the QR code Liquify shows there (Settings
 * → Account → Set up your phone). The sign-in in it goes straight to Liquify here, the way
 * PairActivity hands over the one from the phone's own camera app: no browser, nothing sent
 * or stored. android.hardware.Camera is old but does exactly this in a few lines.
 */
@SuppressWarnings("deprecation")
public final class ScanActivity extends Activity implements TextureView.SurfaceTextureListener, Camera.PreviewCallback {
    /** What the code holds (src/core/pairing.rs): the page's address, then the session. */
    private static final Pattern CODE = Pattern.compile("https://abbas-ag\\.github\\.io/liquify/pair/#([A-Za-z0-9_-]{20,2000})");

    private TextureView view;
    private TextView hint;
    private Camera camera;
    private Camera.Size size;
    private int turn;
    private HandlerThread thread;
    private Handler worker;
    private volatile boolean done;
    private boolean asked, logged;

    public static void open(Activity from) {
        from.startActivity(new Intent(from, ScanActivity.class));
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        float dp = getResources().getDisplayMetrics().density;
        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(0xFF000000);
        view = new TextureView(this);
        view.setSurfaceTextureListener(this);
        root.addView(view);

        View frame = new View(this);
        GradientDrawable ring = new GradientDrawable();
        ring.setCornerRadius(30 * dp);
        ring.setStroke(Math.round(3 * dp), 0xE6FFFFFF);
        frame.setBackground(ring);
        int side = Math.round(290 * dp);
        root.addView(frame, new FrameLayout.LayoutParams(side, side, Gravity.CENTER));

        hint = label("On your computer, open Liquify → Settings → Account → Set up your phone, and point this at the code.", dp);
        FrameLayout.LayoutParams h = new FrameLayout.LayoutParams(-1, -2, Gravity.TOP);
        h.setMargins(Math.round(24 * dp), Math.round(72 * dp), Math.round(24 * dp), 0);
        root.addView(hint, h);

        TextView cancel = label("Cancel", dp);
        cancel.setContentDescription("Cancel scanning");
        cancel.setOnClickListener(v -> finish());
        FrameLayout.LayoutParams c = new FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
        c.bottomMargin = Math.round(64 * dp);
        root.addView(cancel, c);
        setContentView(root);
    }

    private TextView label(String text, float dp) {
        TextView t = new TextView(this);
        t.setText(text);
        t.setTextColor(0xFFFFFFFF);
        t.setTextSize(16);
        t.setGravity(Gravity.CENTER);
        int x = Math.round(22 * dp), y = Math.round(14 * dp);
        t.setPadding(x, y, x, y);
        GradientDrawable pill = new GradientDrawable();
        pill.setColor(0xB3101826);
        pill.setCornerRadius(26 * dp);
        t.setBackground(pill);
        return t;
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) {
            startCamera();
        } else if (!asked) {
            asked = true;
            requestPermissions(new String[] {Manifest.permission.CAMERA}, 1);
        } else {
            // Said no: a tap opens Liquify's permissions (Android may not ask again).
            hint.setText("Liquify needs the camera to read the code. Tap here to allow it, or go back and sign in with your email.");
            hint.setOnClickListener(v -> startActivity(new Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", getPackageName(), null))));
        }
    }

    @Override
    protected void onPause() {
        super.onPause();
        stopCamera();
    }

    private void startCamera() {
        if (camera != null || !view.isAvailable() || done) return;
        try {
            Camera.CameraInfo info = new Camera.CameraInfo();
            int back = -1;
            for (int i = 0; i < Camera.getNumberOfCameras() && back < 0; i++) {
                Camera.getCameraInfo(i, info);
                if (info.facing == Camera.CameraInfo.CAMERA_FACING_BACK) back = i;
            }
            if (back < 0) throw new RuntimeException("no back camera");
            camera = Camera.open(back);
            Camera.Parameters p = camera.getParameters();
            // The sharpest preview up to 1080p (the code has ~65 small squares a side).
            for (Camera.Size s : p.getSupportedPreviewSizes())
                if (s.width <= 1920 && s.height <= 1080 && (size == null || s.width * s.height > size.width * size.height)) size = s;
            if (size == null) size = p.getPreviewSize();
            p.setPreviewSize(size.width, size.height);
            List<String> focus = p.getSupportedFocusModes();
            if (focus != null && focus.contains(Camera.Parameters.FOCUS_MODE_CONTINUOUS_PICTURE)) p.setFocusMode(Camera.Parameters.FOCUS_MODE_CONTINUOUS_PICTURE);
            camera.setParameters(p);
            int screen = getWindowManager().getDefaultDisplay().getRotation();
            turn = (info.orientation - (screen == Surface.ROTATION_90 ? 90 : screen == Surface.ROTATION_180 ? 180 : screen == Surface.ROTATION_270 ? 270 : 0) + 360) % 360;
            camera.setDisplayOrientation(turn);
            fill();
            camera.setPreviewTexture(view.getSurfaceTexture());
            thread = new HandlerThread("scan");
            thread.start();
            worker = new Handler(thread.getLooper());
            // One frame at a time: the next is asked for when this one has been read.
            camera.addCallbackBuffer(new byte[size.width * size.height * 3 / 2 + 1]);
            camera.setPreviewCallbackWithBuffer(this);
            camera.startPreview();
        } catch (Exception e) {
            Log.w("Liquify", "camera", e);
            stopCamera();
            hint.setText("The camera can't be opened right now. Close other apps that use it, or scan the code with your phone's camera app.");
        }
    }

    private void stopCamera() {
        if (camera != null) {
            camera.setPreviewCallbackWithBuffer(null);
            camera.stopPreview();
            camera.release();
            camera = null;
        }
        if (thread != null) thread.quitSafely();
        thread = null;
    }

    /** The picture fills the screen (cut at the sides) instead of being stretched to it. */
    private void fill() {
        if (size == null) return;
        float vw = view.getWidth(), vh = view.getHeight();
        boolean upright = turn % 180 != 0;
        float pw = upright ? size.height : size.width, ph = upright ? size.width : size.height;
        float k = Math.max(vw / pw, vh / ph);
        Matrix m = new Matrix();
        m.setScale(pw * k / vw, ph * k / vh, vw / 2, vh / 2);
        view.setTransform(m);
    }

    @Override
    public void onPreviewFrame(byte[] data, Camera from) {
        Handler w = worker;
        if (data == null || w == null || done) return;
        if (!logged) {
            logged = true;
            Log.i("Liquify", "scanning at " + size.width + "x" + size.height);
        }
        int wide = size.width, high = size.height;
        w.post(() -> {
            String text = read(data, wide, high);
            runOnUiThread(() -> {
                if (text != null) found(text);
                if (camera != null && !done) camera.addCallbackBuffer(data);
            });
        });
    }

    private void found(String text) {
        Matcher m = CODE.matcher(text);
        if (!m.matches()) {
            hint.setText("That's another code. Liquify's is in its own window on your computer: Settings → Account → Set up your phone.");
            return;
        }
        done = true;
        view.performHapticFeedback(HapticFeedbackConstants.CONFIRM);
        PairActivity.offer("liquify://pair?s=" + m.group(1));
        finish();
    }

    /** The QR code in a camera frame (its first width × height bytes are its brightness). */
    static String read(byte[] luma, int width, int height) {
        Map<DecodeHintType, Object> hints = new EnumMap<>(DecodeHintType.class);
        hints.put(DecodeHintType.POSSIBLE_FORMATS, Collections.singletonList(BarcodeFormat.QR_CODE));
        hints.put(DecodeHintType.TRY_HARDER, Boolean.TRUE);
        // Each way of telling dark from light reads frames the other can't (simulated camera
        // pictures: 86 % with one, 93 % with both), and 10+ frames come a second.
        PlanarYUVLuminanceSource src = new PlanarYUVLuminanceSource(luma, width, height, 0, 0, width, height, false);
        for (Binarizer b : new Binarizer[] {new HybridBinarizer(src), new GlobalHistogramBinarizer(src)}) {
            try {
                return new QRCodeReader().decode(new BinaryBitmap(b), hints).getText();
            } catch (ReaderException e) {
                // the next way, or the next frame
            }
        }
        return null;
    }

    @Override
    public void onSurfaceTextureAvailable(SurfaceTexture s, int w, int h) {
        if (checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) startCamera();
    }

    @Override
    public void onSurfaceTextureSizeChanged(SurfaceTexture s, int w, int h) {
        fill();
    }

    @Override
    public boolean onSurfaceTextureDestroyed(SurfaceTexture s) {
        stopCamera();
        return true;
    }

    @Override
    public void onSurfaceTextureUpdated(SurfaceTexture s) {}
}
