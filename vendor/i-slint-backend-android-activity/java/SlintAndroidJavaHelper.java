// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

// cSpell:ignore drawables javahelper Spannable tbstart tbend

package dev.slint.android;

import android.animation.ValueAnimator;
import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.pm.ActivityInfo;
import android.content.res.Configuration;
import android.content.res.TypedArray;
import android.graphics.Insets;
import android.graphics.PorterDuff;
import android.graphics.Rect;
import android.graphics.drawable.Drawable;
import android.os.Build;
import android.provider.Settings;
import android.text.Editable;
import android.text.Selection;
import android.text.SpannableStringBuilder;
import android.util.Log;
import android.view.ActionMode;
import android.view.Gravity;
import android.view.Menu;
import android.view.MenuItem;
import android.view.MotionEvent;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsAnimation;
import android.view.WindowInsetsController;
import android.view.WindowMetrics;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.PopupWindow;
import android.window.OnBackInvokedDispatcher;
import java.util.List;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.FutureTask;

class InputHandle extends ImageView {
    // The ids that callback_move_cursor_handle in javahelper.rs expects.
    static final int CURSOR = 0;
    static final int SELECTION_START = 1;
    static final int SELECTION_END = 2;

    private final SlintInputView mRootView;
    private final PopupWindow mPopupWindow;
    private final int mId;
    private final int mOffsetX;
    private int mCursorX;
    private int mCursorY;
    private float mPressedX;
    private float mPressedY;

    public InputHandle(SlintInputView rootView, int id) {
        super(rootView.getContext());
        mRootView = rootView;
        mId = id;
        Context ctx = rootView.getContext();
        mPopupWindow = new PopupWindow(ctx, null, android.R.attr.textSelectHandleWindowStyle);
        mPopupWindow.setSplitTouchEnabled(true);
        mPopupWindow.setClippingEnabled(false);
        int attr;
        int offsetQuarters;
        switch (id) {
            case SELECTION_START:
                attr = android.R.attr.textSelectHandleLeft;
                offsetQuarters = 3;
                break;
            case SELECTION_END:
                attr = android.R.attr.textSelectHandleRight;
                offsetQuarters = 1;
                break;
            default:
                attr = android.R.attr.textSelectHandle;
                offsetQuarters = 2;
                break;
        }
        TypedArray a = ctx.getTheme().obtainStyledAttributes(new int[] { attr });
        Drawable drawable = a.getDrawable(0);
        a.recycle();
        int width = drawable.getIntrinsicWidth();
        mOffsetX = offsetQuarters * width / 4;
        mPopupWindow.setWidth(width);
        mPopupWindow.setHeight(drawable.getIntrinsicHeight());
        setImageDrawable(drawable);
        mPopupWindow.setContentView(this);
    }

    @Override
    public boolean onTouchEvent(MotionEvent ev) {
        switch (ev.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                mPressedX = ev.getRawX() - mCursorX;
                mPressedY = ev.getRawY() - mCursorY;
                break;
            case MotionEvent.ACTION_MOVE:
                mRootView.finishActionMenu();
                SlintAndroidJavaHelper.moveCursorHandle(mId, Math.round(ev.getRawX() - mPressedX),
                        Math.round(ev.getRawY() - mPressedY));
                break;
        }
        return true;
    }

    public void setPosition(int x, int y) {
        mCursorX = x;
        mCursorY = y;
        x -= mOffsetX;

        if (mPopupWindow.isShowing()) {
            mPopupWindow.update(x, y, -1, -1);
        } else {
            mPopupWindow.showAtLocation(mRootView, Gravity.NO_GRAVITY, x, y);
        }
    }

    public void hide() {
        mPopupWindow.dismiss();
    }

    public void setHandleColor(int color) {
        // ImageView mutates the drawable before applying the filter, so other drawables
        // of the same resource keep their color.
        setColorFilter(color, PorterDuff.Mode.SRC_IN);
    }
}

class SlintInputView extends View {
    private String mText = "";
    private int mCursorPosition = 0;
    private int mAnchorPosition = 0;
    private int mInputType = EditorInfo.TYPE_CLASS_TEXT;
    private int mInBatch = 0;
    private boolean mPending = false;
    private boolean mHasPreedit = false;
    private SlintEditable mEditable;
    // What the keyboard typed and Slint hasn't said back yet (fast typing: a few at a time).
    private final java.util.ArrayList<String> mTyped = new java.util.ArrayList<>();

    private InputHandle mCursorHandle;
    private InputHandle mLeftHandle;
    private InputHandle mRightHandle;
    private Integer mHandleColor;
    private final Rect mSelectionRect = new Rect();
    private ActionMode mCurrentActionMode;
    private boolean mActionMenuDeferred = false;

    // The ids that callback_popup_menu_action in javahelper.rs expects.
    private static final int MENU_CUT = 0;
    private static final int MENU_COPY = 1;
    private static final int MENU_PASTE = 2;
    private static final int MENU_SELECT_ALL = 3;

    private class SlintEditable extends SpannableStringBuilder {
        public SlintEditable() {
            super(mText);
        }

        @Override
        public SpannableStringBuilder replace(int start, int end, CharSequence tb, int tbstart, int tbend) {
            super.replace(start, end, tb, tbstart, tbend);
            hideCursor();
            if (mInBatch == 0) {
                update();
            } else {
                mPending = true;
            }
            return this;
        }

        public void update() {
            mPending = false;
            mText = toString();
            mTyped.add(mText);
            mCursorPosition = Selection.getSelectionStart(this);
            mAnchorPosition = Selection.getSelectionEnd(this);
            int composingStart = BaseInputConnection.getComposingSpanStart(this);
            int composingEnd = BaseInputConnection.getComposingSpanEnd(this);
            mHasPreedit = composingStart != composingEnd;
            SlintAndroidJavaHelper.updateText(mText, mCursorPosition, mAnchorPosition, composingStart, composingEnd);
        }

        public void updateSelection() {
            int cursorPosition = Selection.getSelectionStart(this);
            int anchorPosition = Selection.getSelectionEnd(this);
            int composingStart = BaseInputConnection.getComposingSpanStart(this);
            int composingEnd = BaseInputConnection.getComposingSpanEnd(this);
            boolean hasPreedit = composingStart != composingEnd;
            if (cursorPosition == mCursorPosition && anchorPosition == mAnchorPosition
                    && hasPreedit == mHasPreedit) {
                return;
            }
            // finishComposingText() drops the composing span without a replace(), so the preedit
            // that Slint still shows is only cleared by a full update.
            if (mHasPreedit || hasPreedit) {
                update();
            } else {
                mCursorPosition = cursorPosition;
                mAnchorPosition = anchorPosition;
                SlintAndroidJavaHelper.updateSelection(cursorPosition, anchorPosition);
            }
            getContext().getSystemService(InputMethodManager.class).updateSelection(SlintInputView.this,
                    cursorPosition, anchorPosition, composingStart, composingEnd);
        }
    }

    public SlintInputView(Context context) {
        super(context);
        setFocusable(true);
        setFocusableInTouchMode(true);
        mEditable = new SlintEditable();
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return true;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo outAttrs) {
        outAttrs.inputType = mInputType;
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI;
        outAttrs.initialSelStart = mCursorPosition;
        outAttrs.initialSelEnd = mAnchorPosition;
        return new BaseInputConnection(this, true) {
            @Override
            public Editable getEditable() {
                return mEditable;
            }

            @Override
            public boolean beginBatchEdit() {
                mInBatch += 1;
                return super.beginBatchEdit();
            }

            @Override
            public boolean endBatchEdit() {
                mInBatch -= 1;
                if (mInBatch == 0) {
                    if (mPending) {
                        mEditable.update();
                    } else {
                        mEditable.updateSelection();
                    }
                }
                return super.endBatchEdit();
            }

            @Override
            public boolean setSelection(int start, int end) {
                boolean result = super.setSelection(start, end);
                if (mInBatch == 0) {
                    mEditable.updateSelection();
                }
                return result;
            }
        };
    }

    public void setText(String text, int cursorPosition, int anchorPosition, int preeditStart, int preeditEnd,
            int inputType) {
        boolean typeChanged = mInputType != inputType;
        boolean textChanged = !mText.equals(text);
        int echo = mTyped.indexOf(text);
        if (echo >= 0) mTyped.subList(0, echo + 1).clear();
        boolean selectionChanged = mCursorPosition != cursorPosition || mAnchorPosition != anchorPosition;

        mText = text;
        mCursorPosition = cursorPosition;
        mAnchorPosition = anchorPosition;
        mHasPreedit = preeditStart != preeditEnd;
        mInputType = inputType;

        if (typeChanged) {
            mEditable = new SlintEditable();
            Selection.setSelection(mEditable, cursorPosition, anchorPosition);
            getContext().getSystemService(InputMethodManager.class).restartInput(this);
        } else if (textChanged || selectionChanged) {
            mInBatch += 1;
            try {
                if (textChanged) {
                    mEditable.replace(0, mEditable.length(), text);
                }
                if (Selection.getSelectionStart(mEditable) != cursorPosition
                        || Selection.getSelectionEnd(mEditable) != anchorPosition) {
                    Selection.setSelection(mEditable, cursorPosition, anchorPosition);
                }
            } finally {
                mInBatch -= 1;
                mPending = false;
            }
            InputMethodManager imm = getContext().getSystemService(InputMethodManager.class);
            if (textChanged && echo < 0) {
                // The app changed it (a field's ×): the keyboard forgets the word it was on, or
                // its next suggestion brought back what was deleted.
                mTyped.clear();
                imm.restartInput(this);
            } else {
                imm.updateSelection(this, cursorPosition, anchorPosition, preeditStart, preeditEnd);
            }
        }
    }

    @Override
    protected void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        SlintAndroidJavaHelper.setNightMode(newConfig.uiMode & Configuration.UI_MODE_NIGHT_MASK);
        SlintAndroidJavaHelper.setFontScale(newConfig.fontScale);
    }

    private InputHandle updateHandle(InputHandle handle, int id, int x, int y) {
        if (x == -1) {
            hideHandle(handle);
            return handle;
        }
        if (handle == null) {
            handle = new InputHandle(this, id);
            if (mHandleColor != null) {
                handle.setHandleColor(mHandleColor);
            }
        }
        handle.setPosition(x, y);
        return handle;
    }

    private static void hideHandle(InputHandle handle) {
        if (handle != null) {
            handle.hide();
        }
    }

    public void hideCursor() {
        setCursorPos(0, 0, 0, 0, 0, 0);
    }

    // numHandles: 0=hidden, 1=cursor handle, 2=selection handles
    public void setCursorPos(int leftX, int leftY, int rightX, int rightY, int cursorHeight, int numHandles) {
        int handleHeight = 0;
        if (numHandles == 1) {
            hideHandle(mLeftHandle);
            hideHandle(mRightHandle);
            mCursorHandle = updateHandle(mCursorHandle, InputHandle.CURSOR, leftX, leftY);
            if (leftX != -1) {
                handleHeight = mCursorHandle.getHeight();
            }
        } else if (numHandles == 2) {
            hideHandle(mCursorHandle);
            mLeftHandle = updateHandle(mLeftHandle, InputHandle.SELECTION_START, leftX, leftY);
            if (leftX != -1) {
                handleHeight = mLeftHandle.getHeight();
            }
            mRightHandle = updateHandle(mRightHandle, InputHandle.SELECTION_END, rightX, rightY);
            if (rightX != -1) {
                handleHeight = mRightHandle.getHeight();
            }
            if (!mActionMenuDeferred) {
                showActionMenu();
            }
        } else {
            if (mCursorHandle != null) {
                handleHeight = mCursorHandle.getHeight();
            }
            hideHandle(mCursorHandle);
            hideHandle(mLeftHandle);
            hideHandle(mRightHandle);
            finishActionMenu();
        }

        mSelectionRect.set(Math.min(leftX, rightX), Math.min(leftY, rightY) - cursorHeight,
                Math.max(leftX, rightX), Math.max(leftY, rightY) + handleHeight);
        if (mCurrentActionMode != null) {
            mCurrentActionMode.invalidateContentRect();
        }
    }

    public void setHandleColor(int color) {
        mHandleColor = color;
        for (InputHandle handle : new InputHandle[] { mCursorHandle, mLeftHandle, mRightHandle }) {
            if (handle != null) {
                handle.setHandleColor(color);
            }
        }
    }

    public void showActionMenu() {
        if (mCurrentActionMode != null) {
            mCurrentActionMode.invalidate();
            mCurrentActionMode.hide(0);
            return;
        }
        ActionMode.Callback2 action = new ActionMode.Callback2() {
            @Override
            public boolean onCreateActionMode(ActionMode mode, Menu menu) {
                mode.setTitle(null);
                mode.setSubtitle(null);
                mode.setTitleOptionalHint(true);
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                    menu.setGroupDividerEnabled(true);
                }

                final TypedArray a = getContext().obtainStyledAttributes(new int[] {
                        android.R.attr.actionModeCutDrawable,
                        android.R.attr.actionModeCopyDrawable,
                        android.R.attr.actionModePasteDrawable,
                        android.R.attr.actionModeSelectAllDrawable,
                });

                menu.add(Menu.FIRST, MENU_CUT, 0, android.R.string.cut)
                        .setAlphabeticShortcut('x')
                        .setIcon(a.getDrawable(0));
                menu.add(Menu.FIRST, MENU_COPY, 1, android.R.string.copy)
                        .setAlphabeticShortcut('c')
                        .setIcon(a.getDrawable(1));
                menu.add(Menu.FIRST, MENU_PASTE, 2, android.R.string.paste)
                        .setAlphabeticShortcut('v')
                        .setIcon(a.getDrawable(2));
                menu.add(Menu.FIRST, MENU_SELECT_ALL, 3, android.R.string.selectAll)
                        .setAlphabeticShortcut('a')
                        .setIcon(a.getDrawable(3));

                a.recycle();

                return true;
            }

            @Override
            public boolean onPrepareActionMode(ActionMode mode, Menu menu) {
                int selectionStart = Selection.getSelectionStart(mEditable);
                int selectionEnd = Selection.getSelectionEnd(mEditable);
                int start = Math.min(selectionStart, selectionEnd);
                int end = Math.max(selectionStart, selectionEnd);
                boolean hasSelection = start >= 0 && start != end;
                boolean editable = (mInputType & EditorInfo.TYPE_MASK_CLASS) != EditorInfo.TYPE_NULL;
                boolean password = (mInputType & EditorInfo.TYPE_MASK_VARIATION)
                        == EditorInfo.TYPE_TEXT_VARIATION_PASSWORD;
                ClipboardManager clipboard = getContext().getSystemService(ClipboardManager.class);
                menu.findItem(MENU_CUT).setVisible(hasSelection && editable && !password);
                menu.findItem(MENU_COPY).setVisible(hasSelection && !password);
                menu.findItem(MENU_PASTE).setVisible(editable && clipboard.hasPrimaryClip());
                menu.findItem(MENU_SELECT_ALL).setVisible(start > 0 || end < mEditable.length());
                return true;
            }

            @Override
            public boolean onActionItemClicked(ActionMode mode, MenuItem item) {
                SlintAndroidJavaHelper.popupMenuAction(item.getItemId());
                mode.finish();
                return true;
            }

            @Override
            public void onDestroyActionMode(ActionMode action) {
                mCurrentActionMode = null;
            }

            // Introduced in API level 23
            @Override
            public void onGetContentRect(ActionMode mode, View view, Rect outRect) {
                // The selection rect is in window coordinates, Android expects it relative to the
                // view, which sits below the status bar unless the window is edge-to-edge.
                int[] location = new int[2];
                view.getLocationInWindow(location);
                outRect.set(mSelectionRect);
                outRect.offset(-location[0], -location[1]);
            }
        };
        mCurrentActionMode = startActionMode(action, ActionMode.TYPE_FLOATING);
    }

    void deferActionMenu(boolean deferred) {
        mActionMenuDeferred = deferred;
        if (deferred) {
            finishActionMenu();
        }
    }

    void finishActionMenu() {
        if (mCurrentActionMode != null) {
            mCurrentActionMode.finish();
            mCurrentActionMode = null;
        }
    }
}

public class SlintAndroidJavaHelper {
    private final Activity mActivity;
    private final SlintInputView mInputView;

    public SlintAndroidJavaHelper(Activity activity) {
        mActivity = activity;
        mInputView = new SlintInputView(activity);
        // Liquify patch: a phone stays upright (its pages are made for that); a tablet turns.
        if (activity.getResources().getConfiguration().smallestScreenWidthDp < 600)
            activity.setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_PORTRAIT);
        mActivity.runOnUiThread(this::attachInputView);
    }

    private void attachInputView() {
        FrameLayout.LayoutParams params = new FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT);
        mActivity.addContentView(mInputView, params);
        View rootView = rootView();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            rootView.setOnApplyWindowInsetsListener((v, insets) -> dispatchInsets(insets));
            // Attach the IME animation callback to the input view rather than the
            // decor root: some OEM ROMs fail to render the IME surface when an
            // animation callback is installed on the window's root view.
            mInputView.setWindowInsetsAnimationCallback(
                    new WindowInsetsAnimation.Callback(
                            WindowInsetsAnimation.Callback.DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
                        @Override
                        public WindowInsets onProgress(WindowInsets insets,
                                List<WindowInsetsAnimation> runningAnimations) {
                            return dispatchInsets(insets);
                        }
                    });
        } else {
            rootView.getViewTreeObserver().addOnGlobalLayoutListener(this::dispatchLayoutInsets);
        }
        // On API 34+, Back arrives via OnBackInvokedDispatcher; forward
        // it into Slint's key-event pipeline.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            mActivity.getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                    OnBackInvokedDispatcher.PRIORITY_DEFAULT, SlintAndroidJavaHelper::onBackInvoked);
        }
    }

    private View rootView() {
        return mActivity.getWindow().getDecorView().getRootView();
    }

    private static void sendInsets(Rect window, Rect safeArea, Rect keyboard) {
        setInsets(
                window.top, window.left, window.bottom, window.right,
                safeArea.top, safeArea.left, safeArea.bottom, safeArea.right,
                keyboard.top, keyboard.left, keyboard.bottom, keyboard.right);
    }

    private static Rect safeArea(WindowInsets insets) {
        Insets safeArea = Insets.max(
                insets.getInsets(WindowInsets.Type.systemBars()),
                insets.getInsets(WindowInsets.Type.displayCutout()));
        return new Rect(safeArea.left, safeArea.top, safeArea.right, safeArea.bottom);
    }

    private WindowInsets dispatchInsets(WindowInsets insets) {
        // The listener-supplied `insets` reflects what reaches the decor view
        // AFTER any ancestor has consumed insets, so in edge-to-edge mode the
        // system bars and the display cutout often arrive as zero. Read those
        // from the WindowManager instead, which always returns the unconsumed
        // values. The IME inset still comes from the listener stream so
        // keyboard show/hide animates.
        WindowMetrics metrics = mActivity.getWindowManager().getCurrentWindowMetrics();
        Insets keyboard = insets.getInsets(WindowInsets.Type.ime());
        sendInsets(metrics.getBounds(), safeArea(metrics.getWindowInsets()),
                new Rect(keyboard.left, keyboard.top, keyboard.right, keyboard.bottom));
        return insets;
    }

    private void dispatchLayoutInsets() {
        Rect windowRect = get_view_rect();
        Rect safeArea = get_safe_area();

        // This is only an approximation, because SDK level < 30 doesn't provide
        // a way to get the keyboard area directly.
        Rect visibleRect = new Rect();
        rootView().getWindowVisibleDisplayFrame(visibleRect);
        int top = windowRect.top - visibleRect.top;
        int left = windowRect.left - visibleRect.left;
        int bottom = windowRect.bottom - visibleRect.bottom;
        int right = windowRect.right - visibleRect.right;

        // only take the largest value (it's probably always going to be bottom)
        Rect keyboard = new Rect();
        if (bottom >= Math.max(left, Math.max(top, right))) {
            keyboard.bottom = bottom;
        } else if (left >= Math.max(top, right)) {
            keyboard.left = left;
        } else if (top >= right) {
            keyboard.top = top;
        } else {
            keyboard.right = right;
        }

        sendInsets(windowRect, safeArea, keyboard);
    }

    public void show_keyboard() {
        mActivity.runOnUiThread(() -> {
            mInputView.requestFocus();
            mActivity.getSystemService(InputMethodManager.class).showSoftInput(mInputView, 0);
        });
    }

    public void hide_keyboard() {
        mActivity.runOnUiThread(() -> {
            mActivity.getSystemService(InputMethodManager.class)
                    .hideSoftInputFromWindow(mInputView.getWindowToken(), 0);
            mInputView.clearFocus();
            mInputView.hideCursor();
        });
    }

    // Called from Rust when an OnBackInvokedCallback fires and Slint's key
    // dispatch reports the Back key as unhandled — preserves the legacy
    // Back-closes-the-activity default.
    public void finish_activity() {
        mActivity.runOnUiThread(mActivity::finish);
    }

    // Liquify patch: to the background, as Home does (the app keeps running, music plays on).
    public void move_task_to_back() {
        mActivity.runOnUiThread(() -> mActivity.moveTaskToBack(true));
    }

    public static native void updateText(String text, int cursorPosition, int anchorPosition, int preeditStart,
            int preeditEnd);

    public static native void updateSelection(int cursorPosition, int anchorPosition);

    public static native void setNightMode(int nightMode);

    public static native void setFontScale(float fontScale);

    public static native void onBackInvoked();

    public static native void moveCursorHandle(int id, int posX, int posY);

    public static native void popupMenuAction(int id);

    public static native void setInsets(int windowTop, int windowLeft, int windowBottom, int windowRight,
            int safeAreaTop, int safeAreaLeft, int safeAreaBottom, int safeAreaRight,
            int keyboardTop, int keyboardLeft, int keyboardBottom, int keyboardRight);

    public void set_imm_data(String text, int cursorPosition, int anchorPosition, int preeditStart, int preeditEnd,
            int curX, int curY, int anchorX, int anchorY, int cursorHeight, int inputType,
            boolean showCursorHandles) {
        mActivity.runOnUiThread(() -> {
            int selStart = Math.min(cursorPosition, anchorPosition);
            int selEnd = Math.max(cursorPosition, anchorPosition);
            mInputView.setText(text, selStart, selEnd, preeditStart, preeditEnd, inputType);
            int numHandles = 0;
            if (showCursorHandles) {
                numHandles = cursorPosition == anchorPosition ? 1 : 2;
            }
            if (cursorPosition < anchorPosition) {
                mInputView.setCursorPos(curX, curY, anchorX, anchorY, cursorHeight, numHandles);
            } else {
                mInputView.setCursorPos(anchorX, anchorY, curX, curY, cursorHeight, numHandles);
            }
        });
    }

    public void set_handle_color(int color) {
        mActivity.runOnUiThread(() -> mInputView.setHandleColor(color));
    }

    // Uses dark system bar icons when `light` is true, light ones otherwise.
    public void set_light_system_bars(boolean light) {
        mActivity.runOnUiThread(() -> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                int mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                        | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                mActivity.getWindow().getInsetsController().setSystemBarsAppearance(light ? mask : 0, mask);
                return;
            }
            int flags = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                flags |= View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            }
            View decorView = mActivity.getWindow().getDecorView();
            int visibility = decorView.getSystemUiVisibility();
            decorView.setSystemUiVisibility(light ? visibility | flags : visibility & ~flags);
        });
    }

    public int color_scheme() {
        return mActivity.getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK;
    }

    public float font_scale() {
        return mActivity.getResources().getConfiguration().fontScale;
    }

    // Liquify patch: the highest refresh rate the display offers at its current resolution,
    // for the window's frame-rate vote while animating (lib.rs, glcontext.rs).
    public float max_refresh_rate() {
        android.view.Display d = mActivity.getWindowManager().getDefaultDisplay();
        float best = d.getRefreshRate();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            android.view.Display.Mode cur = d.getMode();
            for (android.view.Display.Mode m : d.getSupportedModes()) {
                if (m.getPhysicalWidth() == cur.getPhysicalWidth()
                        && m.getPhysicalHeight() == cur.getPhysicalHeight()) {
                    best = Math.max(best, m.getRefreshRate());
                }
            }
        }
        return best;
    }

    public boolean animators_enabled() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            return ValueAnimator.areAnimatorsEnabled();
        }
        return Settings.Global.getFloat(mActivity.getContentResolver(), Settings.Global.ANIMATOR_DURATION_SCALE, 1.0f) != 0;
    }

    public int accent_color() {
        TypedArray a = mActivity.getTheme().obtainStyledAttributes(new int[] { android.R.attr.colorAccent });
        int color = a.getColor(0, 0);
        a.recycle();
        return color;
    }

    // Get the size of the window
    public Rect get_view_rect() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            // On Android 11 and above, we can get the window bounds directly
            return mActivity.getWindowManager().getCurrentWindowMetrics().getBounds();
        }
        View rootView = rootView();
        return new Rect(rootView.getLeft(), rootView.getTop(), rootView.getRight(), rootView.getBottom());
    }

    // On SDK level < 30, returns the inset for the safe area and the keyboard.
    // On SDK level >= 30, returns the inset for the safe area only.
    public Rect get_safe_area() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return safeArea(mActivity.getWindowManager().getCurrentWindowMetrics().getWindowInsets());
        }
        // Note: `View.getRootWindowInsets` requires API level 23 or above
        WindowInsets insets = rootView().getRootWindowInsets();
        if (insets == null) {
            return new Rect();
        }
        return new Rect(
                insets.getStableInsetLeft(),
                insets.getStableInsetTop(),
                insets.getStableInsetRight(),
                insets.getStableInsetBottom());
    }

    public void show_action_menu() {
        mActivity.runOnUiThread(mInputView::showActionMenu);
    }

    public void defer_action_menu(boolean deferred) {
        mActivity.runOnUiThread(() -> mInputView.deferActionMenu(deferred));
    }

    public void hide_action_menu() {
        mActivity.runOnUiThread(mInputView::finishActionMenu);
    }

    public String get_clipboard() {
        FutureTask<String> future = new FutureTask<>(() -> {
            ClipData clip = mActivity.getSystemService(ClipboardManager.class).getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) {
                return null;
            }
            CharSequence text = clip.getItemAt(0).coerceToText(mActivity);
            return text == null ? null : text.toString();
        });

        mActivity.runOnUiThread(future);
        try {
            return future.get();
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            return null;
        } catch (ExecutionException e) {
            Log.w("slint", "Failed to read the clipboard", e.getCause());
            return null;
        }
    }

    // ---- Liquify patch: media session, media notification, foreground playback.
    // The session gives the lock screen, the notification shade, Bluetooth and
    // headset buttons the song and its controls; its commands go to Rust
    // (media_command). While a song is loaded the app's foreground service
    // (named by the app, e.g. io.github.abbas_ag.liquify.PlaybackService) holds
    // the media notification, so Android keeps the player running in the
    // background; a partial wake lock keeps the CPU up while it plays.
    public static native void mediaCommand(int command, long arg); // bound as media_command (javahelper.rs)

    // Liquify patch: the phone's media volume (STREAM_MUSIC) is Liquify's volume slider.
    private android.content.BroadcastReceiver mVolumeReceiver;

    private float musicVolume(android.media.AudioManager am) {
        int max = am.getStreamMaxVolume(android.media.AudioManager.STREAM_MUSIC);
        return max <= 0 ? 1f : am.getStreamVolume(android.media.AudioManager.STREAM_MUSIC) / (float) max;
    }

    /** The media volume, 0…1 (and from now on its changes reach the app). */
    public float media_volume() {
        android.media.AudioManager am = (android.media.AudioManager) mActivity.getSystemService(Context.AUDIO_SERVICE);
        watchVolume();
        return musicVolume(am);
    }

    /** Sets the media volume (0…1) to Android's nearest step, without its volume panel. */
    public void set_media_volume(float v) {
        android.media.AudioManager am = (android.media.AudioManager) mActivity.getSystemService(Context.AUDIO_SERVICE);
        int max = am.getStreamMaxVolume(android.media.AudioManager.STREAM_MUSIC);
        int index = Math.round(Math.max(0f, Math.min(1f, v)) * max);
        try {
            am.setStreamVolume(android.media.AudioManager.STREAM_MUSIC, index, 0);
        } catch (SecurityException ignored) {
            // Do Not Disturb may refuse a change.
        }
        watchVolume();
    }

    /** The volume keys, a headset and the system panel change it too: the slider follows. */
    private synchronized void watchVolume() {
        if (mVolumeReceiver != null) return;
        mVolumeReceiver = new android.content.BroadcastReceiver() {
            @Override
            public void onReceive(Context ctx, android.content.Intent i) {
                if (i.getIntExtra("android.media.EXTRA_VOLUME_STREAM_TYPE", -1) != android.media.AudioManager.STREAM_MUSIC) return;
                volumeChanged(musicVolume((android.media.AudioManager) mActivity.getSystemService(Context.AUDIO_SERVICE)));
            }
        };
        android.content.IntentFilter f = new android.content.IntentFilter("android.media.VOLUME_CHANGED_ACTION");
        if (Build.VERSION.SDK_INT >= 33) mActivity.registerReceiver(mVolumeReceiver, f, Context.RECEIVER_NOT_EXPORTED);
        else mActivity.registerReceiver(mVolumeReceiver, f);
    }

    public static native void volumeChanged(float volume); // bound as volume_changed (javahelper.rs)

    /**
     * Liquify patch: a light haptic tap, Android's own (it follows the system's touch
     * feedback setting; no permission). 0 tick (a step: a tab, a switch), 1 confirm (a
     * swipe that did something), 2 press (a key-like press), 3 reject (nothing to do).
     */
    public void haptic(int kind) {
        mActivity.runOnUiThread(() -> {
            int c;
            if (kind == 1) c = Build.VERSION.SDK_INT >= 30 ? android.view.HapticFeedbackConstants.CONFIRM : android.view.HapticFeedbackConstants.VIRTUAL_KEY;
            else if (kind == 2) c = android.view.HapticFeedbackConstants.VIRTUAL_KEY;
            else if (kind == 3) c = Build.VERSION.SDK_INT >= 30 ? android.view.HapticFeedbackConstants.REJECT : android.view.HapticFeedbackConstants.LONG_PRESS;
            // A drag crossing the point where letting go acts (4), and back (5).
            else if (kind == 4) c = Build.VERSION.SDK_INT >= 34 ? android.view.HapticFeedbackConstants.GESTURE_THRESHOLD_ACTIVATE : android.view.HapticFeedbackConstants.CLOCK_TICK;
            else if (kind == 5) c = Build.VERSION.SDK_INT >= 34 ? android.view.HapticFeedbackConstants.GESTURE_THRESHOLD_DEACTIVATE : android.view.HapticFeedbackConstants.CLOCK_TICK;
            else c = android.view.HapticFeedbackConstants.CLOCK_TICK;
            mActivity.getWindow().getDecorView().performHapticFeedback(c);
        });
    }

    private android.media.session.MediaSession mSession;
    private android.os.PowerManager.WakeLock mWakeLock;
    private boolean mForeground;
    private String mService = "";
    private String mArtPath = "";
    private android.graphics.Bitmap mArt;

    private android.media.session.MediaSession mediaSession() {
        if (mSession == null) {
            // The app's own (io.github.abbas_ag.liquify.CarService), which the car has too.
            try {
                mSession = (android.media.session.MediaSession) carService().getMethod("session", Context.class).invoke(null, mActivity);
            } catch (ReflectiveOperationException e) {
                mSession = new android.media.session.MediaSession(mActivity, "Liquify");
            }
            mSession.setCallback(new android.media.session.MediaSession.Callback() {
                @Override public void onPlay() { mediaCommand(1, 0); }
                @Override public void onPause() { mediaCommand(2, 0); }
                @Override public void onSkipToNext() { mediaCommand(4, 0); }
                @Override public void onSkipToPrevious() { mediaCommand(5, 0); }
                @Override public void onStop() { mediaCommand(6, 0); }
                @Override public void onSeekTo(long position) { mediaCommand(7, position); }
                @Override public void onPlayFromMediaId(String id, android.os.Bundle extras) { chosen("car", id); }
                @Override public void onPlayFromSearch(String query, android.os.Bundle extras) { chosen("find", query); }
                @Override public void onCustomAction(String action, android.os.Bundle extras) {
                    if (LIKE_ACTION.equals(action)) mediaCommand(8, 0);
                }
            });
            android.content.Intent launch =
                    mActivity.getPackageManager().getLaunchIntentForPackage(mActivity.getPackageName());
            if (launch != null) {
                mSession.setSessionActivity(android.app.PendingIntent.getActivity(mActivity, 0, launch,
                        android.app.PendingIntent.FLAG_IMMUTABLE | android.app.PendingIntent.FLAG_UPDATE_CURRENT));
            }
        }
        return mSession;
    }

    private Class<?> carService() throws ClassNotFoundException {
        return mActivity.getClassLoader().loadClass(mActivity.getPackageName() + ".CarService");
    }

    /** Liquify patch: a song or list chosen in the car, or asked for by voice: kept as a link
     *  for the app, which is told to take it (command 11). */
    private void chosen(String what, String value) {
        try {
            String link = (String) carService().getMethod("link", String.class, String.class).invoke(null, what, value);
            mActivity.getClassLoader().loadClass(mActivity.getPackageName() + ".PairActivity").getMethod("offer", String.class).invoke(null, link);
            mediaCommand(11, 0);
        } catch (ReflectiveOperationException e) {
            android.util.Log.w("liquify", "from the car: " + e);
        }
    }

    private static final long FROM_CAR = android.media.session.PlaybackState.ACTION_PLAY_FROM_MEDIA_ID
            | android.media.session.PlaybackState.ACTION_PLAY_FROM_SEARCH;

    private android.app.Notification mediaNotification(android.media.session.MediaSession s, String title,
            String artist, boolean playing) {
        android.app.NotificationManager nm = mActivity.getSystemService(android.app.NotificationManager.class);
        if (nm.getNotificationChannel("playback") == null) {
            android.app.NotificationChannel ch = new android.app.NotificationChannel("playback", "Playback",
                    android.app.NotificationManager.IMPORTANCE_LOW);
            ch.setShowBadge(false);
            nm.createNotificationChannel(ch);
        }
        int icon = mActivity.getResources().getIdentifier("ic_stat_media", "drawable", mActivity.getPackageName());
        if (icon == 0) {
            icon = mActivity.getApplicationInfo().icon;
        }
        android.app.Notification.Builder b = new android.app.Notification.Builder(mActivity, "playback")
                .setSmallIcon(icon)
                .setContentTitle(title)
                .setContentText(artist)
                .setStyle(new android.app.Notification.MediaStyle().setMediaSession(s.getSessionToken()))
                .setContentIntent(s.getController().getSessionActivity())
                .setVisibility(android.app.Notification.VISIBILITY_PUBLIC)
                .setCategory(android.app.Notification.CATEGORY_TRANSPORT)
                .setOngoing(playing)
                .setShowWhen(false);
        if (mArt != null) {
            b.setLargeIcon(mArt);
        }
        return b.build();
    }

    // Headphones or a Bluetooth speaker went away while playing: pause, as every player
    // does, instead of carrying on out loud. Listened for only while something plays.
    private android.content.BroadcastReceiver mNoisyReceiver;

    private void watchNoisy(boolean playing) {
        if (playing && mNoisyReceiver == null) {
            mNoisyReceiver = new android.content.BroadcastReceiver() {
                @Override
                public void onReceive(Context ctx, android.content.Intent i) {
                    if (android.media.AudioManager.ACTION_AUDIO_BECOMING_NOISY.equals(i.getAction())) mediaCommand(2, 0);
                }
            };
            android.content.IntentFilter f = new android.content.IntentFilter(android.media.AudioManager.ACTION_AUDIO_BECOMING_NOISY);
            if (Build.VERSION.SDK_INT >= 33) mActivity.registerReceiver(mNoisyReceiver, f, Context.RECEIVER_NOT_EXPORTED);
            else mActivity.registerReceiver(mNoisyReceiver, f);
        } else if (!playing && mNoisyReceiver != null) {
            try {
                mActivity.unregisterReceiver(mNoisyReceiver);
            } catch (IllegalArgumentException ignored) {
            }
            mNoisyReceiver = null;
        }
    }

    // Audio focus, for what Liquify's own player plays (a web player's page asks for itself).
    // Another player's start pauses it. A call or a voice message makes it wait, and it goes
    // on after. Under something short (a message's sound, a direction) it gets quieter.
    private android.media.AudioFocusRequest mFocus;
    private boolean mPlays;      // the player plays, as last said
    private boolean mFocused;
    private boolean mWaits;      // paused for somebody who will be done
    private int mRefused;
    private static final int DUCK = 9, YIELD = 10;     // (see mediaCommand)

    /** The player plays from now on, or it's paused. */
    public void audio_focus(boolean plays) {
        mActivity.runOnUiThread(() -> {
            mPlays = plays;
            if (plays) {
                mWaits = false;
                mRefused = 0;
                askFocus();
            } else if (!mWaits && mFocus != null) {
                mActivity.getSystemService(android.media.AudioManager.class).abandonAudioFocusRequest(mFocus);
                mFocused = false;
                mediaCommand(DUCK, 0);
            }
        });
    }

    private void askFocus() {
        if (mFocused || !mPlays) return;
        if (mFocus == null) {
            mFocus = new android.media.AudioFocusRequest.Builder(android.media.AudioManager.AUDIOFOCUS_GAIN)
                    .setAudioAttributes(new android.media.AudioAttributes.Builder()
                            .setUsage(android.media.AudioAttributes.USAGE_MEDIA)
                            .setContentType(android.media.AudioAttributes.CONTENT_TYPE_MUSIC).build())
                    .setAcceptsDelayedFocusGain(true)
                    .setOnAudioFocusChangeListener(this::focusChanged)
                    .build();
        }
        android.media.AudioManager am = mActivity.getSystemService(android.media.AudioManager.class);
        int r = am.requestAudioFocus(mFocus);
        if (r == android.media.AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
            mFocused = true;
            mediaCommand(DUCK, 0);
        } else if (r == android.media.AudioManager.AUDIOFOCUS_REQUEST_DELAYED) {
            mWaits = true;
            mediaCommand(YIELD, 0);
        } else if (am.getMode() != android.media.AudioManager.MODE_NORMAL) {
            mediaCommand(YIELD, 0);     // a call
        } else if (mRefused++ < 3) {
            // Started from the notification, the service may not count as in front yet.
            new android.os.Handler(android.os.Looper.getMainLooper()).postDelayed(this::askFocus, 700);
        }
    }

    private void focusChanged(int change) {
        if (change == android.media.AudioManager.AUDIOFOCUS_GAIN) {
            mFocused = true;
            mediaCommand(DUCK, 0);
            if (mWaits) {
                mWaits = false;
                mediaCommand(1, 0);
            }
        } else if (change == android.media.AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK) {
            mediaCommand(DUCK, 1);
        } else {
            mFocused = false;
            mWaits = change == android.media.AudioManager.AUDIOFOCUS_LOSS_TRANSIENT && (mPlays || mWaits);
            mediaCommand(YIELD, 0);
        }
    }

    private void holdWakeLock(boolean hold) {
        if (mWakeLock == null) {
            mWakeLock = mActivity.getSystemService(android.os.PowerManager.class)
                    .newWakeLock(android.os.PowerManager.PARTIAL_WAKE_LOCK, "liquify:playback");
        }
        if (hold && !mWakeLock.isHeld()) {
            mWakeLock.acquire();
        } else if (!hold && mWakeLock.isHeld()) {
            mWakeLock.release();
        }
        if (FREEZES && hold != (mSilence != null)) playSilence(hold);
    }

    // Phones by Tecno, Infinix and itel look about 5 s after the screen goes off (or another app
    // comes in front), and an app without sound at that moment is frozen for good: also in the
    // second between two songs, playback service or not (measured on a Tecno KM4, Dec 2026).
    // So there silence plays along with the music.
    private static final boolean FREEZES = android.os.Build.MANUFACTURER.toLowerCase(java.util.Locale.ROOT).matches("(tecno|infinix|itel).*");
    private android.media.AudioTrack mSilence;

    private void playSilence(boolean on) {
        if (mSilence != null) mSilence.release();
        mSilence = null;
        if (!on) return;
        try {
            byte[] none = new byte[2 * 8000];
            mSilence = new android.media.AudioTrack.Builder()
                    .setAudioAttributes(new android.media.AudioAttributes.Builder().setUsage(android.media.AudioAttributes.USAGE_MEDIA).setContentType(android.media.AudioAttributes.CONTENT_TYPE_MUSIC).build())
                    .setAudioFormat(new android.media.AudioFormat.Builder().setSampleRate(8000).setEncoding(android.media.AudioFormat.ENCODING_PCM_16BIT).setChannelMask(android.media.AudioFormat.CHANNEL_OUT_MONO).build())
                    .setTransferMode(android.media.AudioTrack.MODE_STATIC).setBufferSizeInBytes(none.length).build();
            mSilence.write(none, 0, none.length);
            mSilence.setLoopPoints(0, none.length / 2, -1);
            mSilence.play();
        } catch (RuntimeException e) {
            android.util.Log.w("Liquify", "silence: " + e);
        }
    }

    // The session's state as last reported (the heart is added to it again when it changes).
    private static final String LIKE_ACTION = "io.github.abbas_ag.liquify.LIKE";
    private long mActions;
    private int mState = -1;
    private long mPosition, mUpdated;
    private boolean mCanLike, mLiked;

    private void pushState(android.media.session.MediaSession s) {
        android.media.session.PlaybackState.Builder b = new android.media.session.PlaybackState.Builder()
                .setActions(mActions)
                .setState(mState, mPosition, mState == android.media.session.PlaybackState.STATE_PLAYING ? 1f : 0f, mUpdated);
        // Liked Songs, as Spotify's own notification has it: a custom action, shown by the
        // notification shade's and lock screen's media controls beside the transport.
        int icon = mActivity.getResources().getIdentifier(mLiked ? "ic_heart_fill" : "ic_heart", "drawable",
                mActivity.getPackageName());
        int label = mActivity.getResources().getIdentifier(mLiked ? "heart_remove" : "heart_add", "string",
                mActivity.getPackageName());
        if (mCanLike && icon != 0 && label != 0) {
            b.addCustomAction(new android.media.session.PlaybackState.CustomAction.Builder(LIKE_ACTION,
                    mActivity.getString(label), icon).build());
        }
        s.setPlaybackState(b.build());
    }

    /** Liquify patch: the notification's heart for the song playing (shown when canLike). */
    public void media_like(boolean canLike, boolean liked) {
        mActivity.runOnUiThread(() -> {
            if (canLike == mCanLike && liked == mLiked) return;
            mCanLike = canLike;
            mLiked = liked;
            if (mSession != null && mState >= 0 && mSession.isActive()) pushState(mSession);
        });
    }

    public void media_update(String service, String title, String artist, String album, String artPath,
            long durationMs, long positionMs, boolean playing, boolean active, boolean canPrev, boolean canNext,
            boolean canSeek) {
        mActivity.runOnUiThread(() -> {
            mService = service;
            android.media.session.MediaSession s = mediaSession();
            if (!active) {
                // (A headset's play button goes on with the song from last time.)
                s.setPlaybackState(new android.media.session.PlaybackState.Builder()
                        .setActions(android.media.session.PlaybackState.ACTION_PLAY | FROM_CAR)
                        .setState(android.media.session.PlaybackState.STATE_STOPPED, 0, 0f).build());
                s.setActive(false);
                if (mForeground) {
                    mActivity.stopService(new android.content.Intent().setClassName(mActivity.getPackageName(), mService));
                    mForeground = false;
                }
                mActivity.getSystemService(android.app.NotificationManager.class).cancel(1);
                holdWakeLock(false);
                watchNoisy(false);
                return;
            }
            if (!artPath.equals(mArtPath)) {
                mArtPath = artPath;
                mArt = artPath.isEmpty() ? null : android.graphics.BitmapFactory.decodeFile(artPath);
            }
            android.media.MediaMetadata.Builder m = new android.media.MediaMetadata.Builder()
                    .putString(android.media.MediaMetadata.METADATA_KEY_TITLE, title)
                    .putString(android.media.MediaMetadata.METADATA_KEY_ARTIST, artist)
                    .putString(android.media.MediaMetadata.METADATA_KEY_ALBUM, album)
                    .putLong(android.media.MediaMetadata.METADATA_KEY_DURATION, durationMs);
            if (mArt != null) {
                m.putBitmap(android.media.MediaMetadata.METADATA_KEY_ALBUM_ART, mArt);
            }
            s.setMetadata(m.build());
            long actions = FROM_CAR | android.media.session.PlaybackState.ACTION_PLAY
                    | android.media.session.PlaybackState.ACTION_PAUSE
                    | android.media.session.PlaybackState.ACTION_PLAY_PAUSE
                    | android.media.session.PlaybackState.ACTION_STOP;
            if (canNext) actions |= android.media.session.PlaybackState.ACTION_SKIP_TO_NEXT;
            if (canPrev) actions |= android.media.session.PlaybackState.ACTION_SKIP_TO_PREVIOUS;
            if (canSeek) actions |= android.media.session.PlaybackState.ACTION_SEEK_TO;
            mActions = actions;
            mState = playing ? android.media.session.PlaybackState.STATE_PLAYING
                    : android.media.session.PlaybackState.STATE_PAUSED;
            mPosition = positionMs;
            mUpdated = android.os.SystemClock.elapsedRealtime();
            pushState(s);
            s.setActive(true);
            android.app.Notification n = mediaNotification(s, title, artist, playing);
            if (!mForeground) {
                // Starting a foreground service is allowed while the app is in front,
                // where a song gets started; afterwards the notification is updated.
                try {
                    mActivity.startForegroundService(new android.content.Intent()
                            .setClassName(mActivity.getPackageName(), mService).putExtra("notification", n));
                    mForeground = true;
                } catch (RuntimeException e) {
                    mActivity.getSystemService(android.app.NotificationManager.class).notify(1, n);
                }
            } else {
                mActivity.getSystemService(android.app.NotificationManager.class).notify(1, n);
            }
            holdWakeLock(playing);
            watchNoisy(playing);
        });
    }

    // Liquify patch: runtime permissions (the music files need READ_MEDIA_AUDIO).
    public boolean has_permission(String permission) {
        return mActivity.checkSelfPermission(permission)
                == android.content.pm.PackageManager.PERMISSION_GRANTED;
    }

    public void request_permission(String permission) {
        mActivity.runOnUiThread(() -> mActivity.requestPermissions(new String[] { permission }, 4242));
    }

    // Liquify patch: open a link in the app that handles it (browser, Spotify, ...).
    public void open_url(String url) {
        mActivity.runOnUiThread(() -> {
            try {
                android.content.Intent i = new android.content.Intent(
                        android.content.Intent.ACTION_VIEW, android.net.Uri.parse(url));
                i.addFlags(android.content.Intent.FLAG_ACTIVITY_NEW_TASK);
                mActivity.startActivity(i);
            } catch (RuntimeException e) {
                // Nothing handles it, or Android doesn't let it out: nothing to open.
                android.util.Log.w("liquify", "not opened: " + e);
            }
        });
    }

    // Liquify patch: Android's sheet for sending `text` to someone.
    public void share(String text) {
        mActivity.runOnUiThread(() -> mActivity.startActivity(android.content.Intent.createChooser(
                new android.content.Intent(android.content.Intent.ACTION_SEND).setType("text/plain")
                        .putExtra(android.content.Intent.EXTRA_TEXT, text), null)));
    }

    public void set_clipboard(String text) {
        mActivity.runOnUiThread(() -> mActivity.getSystemService(ClipboardManager.class)
                .setPrimaryClip(ClipData.newPlainText(null, text)));
    }
}
