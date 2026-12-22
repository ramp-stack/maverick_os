use winit::event::{TouchPhase, WindowEvent};
use winit::event_loop::EventLoopProxy;
use winit::keyboard::{Key, NamedKey};
use crossfire::{spsc, AsyncRx, AsyncTx};

use block2::{DynBlock, RcBlock};
use dispatch2::{DispatchQueue, DispatchQoS, GlobalQueueIdentifier, MainThreadBound};
use objc2::{
    AnyThread, MainThreadOnly, MainThreadMarker, extern_class, extern_methods,
    define_class, extern_protocol, msg_send, sel, ClassType, DefinedClass, Message
};
use objc2_ui_kit::UIApplicationDelegate;
use objc2_foundation::{
    NSBundle, NSError, NSUserActivity, NSPredicate,
    NSString, NSArray, NSSet, NSData, NSNotification, NSNotificationCenter, NSObject,
    NSObjectProtocol, NSNumber, NSValue, NSURL, NSDictionary, NSMutableCopying, NSRunLoop, NSRunLoopCommonModes,
    NSObjectNSKeyValueObserverRegistration, NSKeyValueObservingOptions,
    NSKeyValueChangeOldKey, NSKeyValueChangeNewKey,
};
use objc2_avf_audio::{
    AVAudioSession, AVAudioSessionCategoryPlayback, AVAudioSessionCategoryPlayAndRecord, AVAudioSessionSetActiveOptions,
    AVAudioSessionRouteChangeNotification, AVAudioSessionRouteChangeReasonKey,
    AVAudioSessionRouteChangeReason, AVAudioSessionInterruptionNotification,
    AVAudioSessionInterruptionTypeKey, AVAudioSessionInterruptionType,
};
use objc2_core_foundation::{CGPoint, CGRect};
use objc2_contacts::{
    CNAuthorizationStatus, CNContact, CNContactFetchRequest, CNContactFormatter,
    CNContactFormatterStyle, CNContactStore, CNEntityType, CNKeyDescriptor, CNLabeledValue,
    CNPostalAddressFormatter, CNPostalAddressFormatterStyle,
    CNContactIdentifierKey, CNContactNamePrefixKey, CNContactGivenNameKey,
    CNContactMiddleNameKey, CNContactFamilyNameKey, CNContactNameSuffixKey,
    CNContactNicknameKey, CNContactOrganizationNameKey, CNContactDepartmentNameKey,
    CNContactJobTitleKey, CNContactImageDataKey, CNContactThumbnailImageDataKey,
    CNContactPhoneNumbersKey, CNContactEmailAddressesKey, CNContactPostalAddressesKey,
    CNContactBirthdayKey, CNContactUrlAddressesKey,
};
use objc2_quartz_core::{CACurrentMediaTime, CADisplayLink, CAFrameRateRange, CATransaction};
use objc2::runtime::{AnyObject, Bool, ProtocolObject, Sel};
use objc2::rc::{autoreleasepool, Retained, Allocated, Weak};
use objc2_ui_kit::{
    UIPasteboard, UIApplication, UIImpactFeedbackGenerator, UIImpactFeedbackStyle, UIImage,
    UIViewController, UIViewAutoresizing, UIWindow, UIWindowScene, UISceneActivationState, UIScene,
    UISceneDelegate, UIWindowSceneDelegate, UISceneSession, UISceneConnectionOptions, UIOpenURLContext,
    UIActivityViewController, UIResponder, UIDocumentPickerViewController,
    UIDocumentPickerDelegate, UIApplicationState, UIApplicationDidBecomeActiveNotification,
    UIApplicationDidFinishLaunchingNotification, UISceneDidActivateNotification,
    UIWindowDidBecomeKeyNotification, UIWindowDidBecomeVisibleNotification,
    UIViewControllerTransitionCoordinator, UIViewControllerTransitionCoordinatorContext,
    UIAlertAction, UIAlertActionStyle, UIAlertController, UIAlertControllerStyle,
    UIAdaptivePresentationControllerDelegate, UIPresentationController,
    UITextView, UITextViewDelegate, UIScrollView, UIScrollViewDelegate, UITextInput, NSTextContainer,
    UITextAutocorrectionType, UITextSpellCheckingType, UIColor, UIEvent,
    UIGestureRecognizer, UIGestureRecognizerDelegate, UITouch,
    UIScrollViewKeyboardDismissMode, UIScrollViewContentInsetAdjustmentBehavior,
    NSObjectUIAccessibility, NSValueUIGeometryExtensions,
    UIKeyboardDidShowNotification, UIKeyboardDidHideNotification, UIKeyboardDidChangeFrameNotification,
    UIKeyboardWillChangeFrameNotification,
    UIKeyboardFrameEndUserInfoKey, UIKeyboardIsLocalUserInfoKey,
};
use objc2_photos_ui::{
    PHPickerConfiguration, PHPickerResult,
    PHPickerViewControllerDelegate,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use objc2_ui_kit::UIView;
// objc2 marks storyboard APIs deprecated for visionOS; they remain the iOS launch-screen API.
#[allow(deprecated)]
use objc2_ui_kit::UIStoryboard;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::io::Cursor;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::ptr::NonNull;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::hardware::{
    Data, DeviceContact, Hardware, Image, Media, Pickable, Picked, PickResult, PushToken,
};
use super::picker::PickKind;
use super::apple::{AudioType, MovieType, PickRequest, PickState};
use super::apple::MediaCommands;
use crate::inputs::{Input, Media as MediaInput, DeviceInput, MouseState};
use crate::events::{Events as AppEvents, Output};

static AUDIO_SESSIONS: Mutex<(usize, usize)> = Mutex::new((0, 0));
thread_local! {static PUSH: _Push = _Push::new();}

#[derive(Clone)]
pub struct Keyboard(Rc<Keyboards>);
impl Keyboard {
    pub(crate) fn new(proxy: EventLoopProxy<Output>, inset: Arc<KeyboardInset>) -> Self {
        Self(Rc::new(Keyboards {proxy, inset, view: RefCell::new(None)}))
    }

    pub fn show(&self, dismiss_padding: f32) {
        let mtm = MainThreadMarker::new().unwrap();
        let parent = self.0.inset.view.get(mtm).superview().unwrap();
        let window = parent.window().unwrap();
        parent.keyboardLayoutGuide().setKeyboardDismissPadding(dismiss_padding as f64);
        let mut current = self.0.view.borrow_mut();
        let view = current.get_or_insert_with(|| {
            let view = KeyboardView::alloc(mtm).set_ivars(KeyboardIvars {
                active: Cell::new(true), flushing: Cell::new(false), proxy: self.0.proxy.clone(),
            });
            let view: Retained<KeyboardView> = unsafe {
                msg_send![
                    super(view), initWithFrame: window.bounds(), textContainer: None::<&NSTextContainer>
                ]
            };
            unsafe {view.setDelegate(Some(ProtocolObject::from_ref(&*view)));}
            view.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
            view.setOpaque(false);
            view.setBackgroundColor(Some(&UIColor::clearColor()));
            view.setTextColor(Some(&UIColor::clearColor()));
            unsafe {view.setTintColor(Some(&UIColor::clearColor()));}
            view.setShowsVerticalScrollIndicator(false);
            view.setShowsHorizontalScrollIndicator(false);
            view.setScrollsToTop(false);
            view.setAlwaysBounceVertical(true);
            view.setDelaysContentTouches(false);
            view.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
            view.setAccessibilityElementsHidden(true, mtm);
            window.addSubview(&view);
            view.setKeyboardDismissMode(UIScrollViewKeyboardDismissMode::Interactive);
            let pan = view.panGestureRecognizer();
            pan.setCancelsTouchesInView(false);
            pan.setDelaysTouchesBegan(false);
            pan.setDelaysTouchesEnded(false);
            // UIKit scrolls this invisible input; Prism's renderer and coordinates stay fixed.
            parent.addGestureRecognizer(&pan);
            view
        });
        view.ivars().active.set(true);
        let mut children = vec![window.into_super()];
        let mut editing = false;
        while let Some(child) = children.pop() {
            if child.isFirstResponder()
                && child.downcast_ref::<UITextView>().is_some_and(|text| text.isEditable()) {
                editing = true;
                break
            }
            children.extend(child.subviews());
        }
        if !editing {view.becomeFirstResponder();}
    }

    pub fn hide(&self) {
        let mtm = MainThreadMarker::new().unwrap();
        let current = self.0.view.borrow();
        if let Some(view) = current.as_ref() {view.ivars().active.set(false);}
        // Native text overlays can own the responder before our input bridge is needed.
        if let Some(window) = self.0.inset.view.get(mtm).window() {window.endEditing(true);}
        if let Some(view) = current.as_ref() {view.setText(None);}
    }

    pub fn visible(&self) -> bool {self.0.inset.get().1}
}

pub struct SafeArea;
impl SafeArea {
    pub fn is_mobile() -> bool {true}
    pub fn physical(window: &winit::window::Window) -> crate::PhysicalWindow {
        // Winit's iOS inner size excludes safe-area insets; rendering and touches do not.
        let size = window.outer_size();
        crate::PhysicalWindow {
            width: size.width, height: size.height, scale_factor: window.scale_factor(),
        }
    }
    pub fn get(window: &winit::window::Window) -> (f32, f32, f32, f32) {
        let RawWindowHandle::UiKit(handle) = window.window_handle().unwrap().as_raw() else {
            unreachable!()
        };
        let view = unsafe {handle.ui_view.cast::<UIView>().as_ref()};
        let insets = view.safeAreaInsets();
        (insets.top as f32, insets.left as f32, insets.bottom as f32, insets.right as f32)
    }
    fn window() -> Retained<UIWindow> {
        let app = UIApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let scenes: Retained<NSSet<UIScene>> = app.connectedScenes();

        let window = scenes.into_iter().find_map(|scene| {
            if scene.activationState() != UISceneActivationState::ForegroundActive {return None}
            scene.downcast::<UIWindowScene>().ok()?.keyWindow()
        });
        #[allow(deprecated)]
        window.or_else(|| app.keyWindow().filter(|window| window.windowScene().is_none()))
            .expect("No application window is available")
    }
}

pub struct LaunchScreen(Option<Retained<UIViewController>>);
impl LaunchScreen {
    #[allow(deprecated)]
    pub fn new(window: &crate::Window) -> Self {
        let mtm = MainThreadMarker::new().unwrap();
        let bundle = NSBundle::mainBundle();
        let controller = bundle.objectForInfoDictionaryKey(&NSString::from_str("UILaunchStoryboardName"))
            .and_then(|name| name.downcast::<NSString>().ok())
            .and_then(|name| {
                UIStoryboard::storyboardWithName_bundle(&name, Some(&bundle), mtm)
                    .instantiateInitialViewController()
            });
        if let Some(controller) = &controller {
            let RawWindowHandle::UiKit(handle) = window.window_handle().unwrap().as_raw() else {
                unreachable!()
            };
            let parent = unsafe {handle.ui_view.cast::<UIView>().as_ref()};
            let root = parent.window().unwrap().rootViewController().unwrap();
            root.addChildViewController(controller);
            let view = controller.view().expect("Launch storyboard has no view");
            view.setFrame(parent.bounds());
            view.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight);
            view.setUserInteractionEnabled(false);
            view.setAccessibilityElementsHidden(true, mtm);
            // Keep the launch view above the Metal layer added during renderer initialization.
            view.layer().setZPosition(1.0);
            parent.addSubview(&view);
            view.layoutIfNeeded();
            controller.didMoveToParentViewController(Some(&root));
            // Commit the splash before synchronous application and renderer initialization.
            CATransaction::flush();
        }
        Self(controller)
    }

    pub fn dismiss(&mut self) {
        if let Some(controller) = self.0.take() {
            controller.willMoveToParentViewController(None);
            if let Some(view) = controller.view() {view.removeFromSuperview();}
            controller.removeFromParentViewController();
        }
    }
}
impl Drop for LaunchScreen {
    fn drop(&mut self) {self.dismiss();}
}

pub struct KeyboardInset {
    view: MainThreadBound<Retained<KeyboardAnimation>>,
    display: MainThreadBound<Retained<CADisplayLink>>,
    visible: MainThreadBound<Rc<Cell<bool>>>,
    observers: MainThreadBound<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
}
impl KeyboardInset {
    pub fn new(window: &winit::window::Window, proxy: EventLoopProxy<Output>) -> Self {
        let mtm = MainThreadMarker::new().unwrap();
        let RawWindowHandle::UiKit(handle) = window.window_handle().unwrap().as_raw() else {
            unreachable!()
        };
        let parent = unsafe {handle.ui_view.cast::<UIView>().as_ref()};
        let guide = parent.keyboardLayoutGuide();
        guide.setFollowsUndockedKeyboard(true);
        guide.setUsesBottomSafeArea(false);
        let view = KeyboardAnimation::alloc(mtm).set_ivars((proxy.clone(), Cell::new(true)));
        let view: Retained<KeyboardAnimation> = unsafe {
            msg_send![super(view), initWithFrame: CGRect::ZERO]
        };
        view.setTranslatesAutoresizingMaskIntoConstraints(false);
        view.setUserInteractionEnabled(false);
        view.setAccessibilityElementsHidden(true, mtm);
        parent.addSubview(&view);
        view.topAnchor().constraintEqualToAnchor(&guide.topAnchor()).setActive(true);
        view.bottomAnchor().constraintEqualToAnchor(&parent.bottomAnchor()).setActive(true);
        view.leadingAnchor().constraintEqualToAnchor(&parent.leadingAnchor()).setActive(true);
        view.trailingAnchor().constraintEqualToAnchor(&parent.trailingAnchor()).setActive(true);
        parent.layoutIfNeeded();
        let display = unsafe {CADisplayLink::displayLinkWithTarget_selector(&view, sel!(frame:))};
        display.setPaused(true);
        unsafe {display.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);}
        let visible = Rc::new(Cell::new(false));
        let center = NSNotificationCenter::defaultCenter();
        let mut observers = Vec::new();
        for (name, hidden, finished) in unsafe {[
            (UIKeyboardDidShowNotification, false, true),
            (UIKeyboardDidChangeFrameNotification, false, true),
            (UIKeyboardDidHideNotification, true, true),
            (UIKeyboardWillChangeFrameNotification, false, false),
        ]} {
            let visible = visible.clone();
            let view = view.clone();
            let display = display.clone();
            let parent = parent.retain();
            let proxy = proxy.clone();
            let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
                let notification = unsafe {notification.as_ref()};
                let Some(showing) = Self::visibility(notification, hidden, &parent) else {return};
                if finished || showing {visible.set(showing);}
                view.ivars().1.set(finished);
                display.setPaused(false);
                let _ = proxy.send_event(Output::GeometryChanged);
            });
            observers.push(unsafe {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block)
            });
        }
        Self {
            view: MainThreadBound::new(view, mtm), display: MainThreadBound::new(display, mtm),
            visible: MainThreadBound::new(visible, mtm), observers: MainThreadBound::new(observers, mtm),
        }
    }

    pub fn get(&self) -> (f32, bool) {
        let mtm = MainThreadMarker::new().unwrap();
        let view = self.view.get(mtm);
        let parent = view.superview().unwrap();
        let layer = view.layer();
        // The layout frame is the animation's destination; the presentation layer is onscreen now.
        let frame = unsafe {layer.presentationLayer()}.unwrap_or_else(|| layer.clone()).frame();
        let overlap = frame.size.height.max(0.0).min(parent.bounds().size.height) as f32;
        (overlap, overlap > 0.0 || self.visible.get(mtm).get())
    }

    fn visibility(notification: &NSNotification, hidden: bool, view: &UIView) -> Option<bool> {
        let info = notification.userInfo()?;
        if info.objectForKey(unsafe {UIKeyboardIsLocalUserInfoKey})
            .and_then(|value| value.downcast::<NSNumber>().ok()).is_some_and(|value| !value.boolValue()) {
            return None
        }
        if hidden {return Some(false)}
        let frame = info.objectForKey(unsafe {UIKeyboardFrameEndUserInfoKey})?
            .downcast::<NSValue>().ok()?;
        let window = view.window()?;
        let frame = window.convertRect_fromWindow(unsafe {frame.CGRectValue()}, None);
        let area = window.bounds();
        let left = frame.origin.x.max(area.origin.x);
        let top = frame.origin.y.max(area.origin.y);
        let right = (frame.origin.x + frame.size.width).min(area.origin.x + area.size.width);
        let bottom = (frame.origin.y + frame.size.height).min(area.origin.y + area.size.height);
        Some(right > left && bottom > top)
    }
}
impl Drop for KeyboardInset {
    fn drop(&mut self) {
        dispatch2::run_on_main(|mtm| {
            let center = NSNotificationCenter::defaultCenter();
            for observer in self.observers.get(mtm) {unsafe {
                center.removeObserver(AsRef::<AnyObject>::as_ref(&**observer));
            }}
            self.display.get(mtm).invalidate();
            self.view.get(mtm).removeFromSuperview();
        });
    }
}

pub struct AudioSession {
    recording: bool,
}
impl AudioSession {
    pub fn playback_state(_playing: Option<bool>) {}
    pub fn new() -> Result<Self, String> {Self::acquire(false)}
    pub fn recording() -> Result<Self, String> {Self::acquire(true)}
    pub fn configure_capture(session: &objc2_av_foundation::AVCaptureSession) {
        unsafe {session.setAutomaticallyConfiguresApplicationAudioSession(false);}
    }
    fn acquire(recording: bool) -> Result<Self, String> {
        let session = unsafe {AVAudioSession::sharedInstance()};
        let mut sessions = AUDIO_SESSIONS.lock().unwrap();
        unsafe {
            let category = if recording || sessions.1 > 0 {
                AVAudioSessionCategoryPlayAndRecord
            } else {AVAudioSessionCategoryPlayback}.unwrap();
            session.setCategory_error(category).map_err(|error| error.localizedDescription().to_string())?;
            session.setActive_error(true).map_err(|error| error.localizedDescription().to_string())?;
        }
        if recording {sessions.1 += 1;} else {sessions.0 += 1;}
        Ok(Self {recording})
    }
}
impl Drop for AudioSession {
    fn drop(&mut self) {
        let mut sessions = AUDIO_SESSIONS.lock().unwrap();
        if self.recording {sessions.1 -= 1;} else {sessions.0 -= 1;}
        let result = unsafe {
            let session = AVAudioSession::sharedInstance();
            if sessions.0 == 0 && sessions.1 == 0 {
                session.setActive_withOptions_error(
                    false, AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation,
                )
            } else {
                let category = if sessions.1 > 0 {
                    AVAudioSessionCategoryPlayAndRecord
                } else {AVAudioSessionCategoryPlayback}.unwrap();
                session.setCategory_error(category)
            }
        };
        if let Err(error) = result {log::warn!("Could not release audio session: {error}");}
    }
}

/// Coalesces drawing requests onto the next refresh of this window's display.
pub(crate) struct FrameClock {
    target: Retained<FrameTarget>,
    display: Retained<CADisplayLink>,
}
impl FrameClock {
    pub(crate) fn new(window: &crate::Window) -> Self {
        let mtm = MainThreadMarker::new().unwrap();
        let target = FrameTarget::alloc(mtm).set_ivars(FrameState {
            window: window.clone(), pending: Cell::new(false), time: Cell::new(None),
        });
        let target: Retained<FrameTarget> = unsafe {msg_send![super(target), init]};
        let RawWindowHandle::UiKit(handle) = window.window_handle().unwrap().as_raw() else {
            unreachable!()
        };
        let parent = unsafe {handle.ui_view.cast::<UIView>().as_ref()};
        let screen = parent.window().map(|window| window.screen());
        let maximum = screen.as_ref().map_or(60, |screen| screen.maximumFramesPerSecond()).max(1);
        let display = screen.and_then(|screen| unsafe {
            screen.displayLinkWithTarget_selector(&target, sel!(frame:))
        }).unwrap_or_else(|| unsafe {
            CADisplayLink::displayLinkWithTarget_selector(&target, sel!(frame:))
        });
        if objc2::available!(ios = 15.0) {
            // The system can lower this preference for power or thermal constraints.
            display.setPreferredFrameRateRange(CAFrameRateRange {
                minimum: (maximum as f32).min(60.0),
                maximum: maximum as f32, preferred: maximum as f32,
            });
        } else {
            #[allow(deprecated)]
            display.setPreferredFramesPerSecond(maximum);
        }
        display.setPaused(true);
        unsafe {display.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);}
        Self {target, display}
    }

    pub(crate) fn request(&self) {
        if !self.target.ivars().pending.replace(true) {self.display.setPaused(false);}
    }

    pub(crate) fn cancel(&self) {
        self.display.setPaused(true);
        self.target.ivars().pending.set(false);
        self.target.ivars().time.set(None);
    }

    pub(crate) fn time(&self) -> Instant {
        self.target.ivars().time.take().unwrap_or_else(Instant::now)
    }
}
impl Drop for FrameClock {
    fn drop(&mut self) {self.display.invalidate();}
}

struct FrameState {
    window: crate::Window,
    pending: Cell<bool>,
    time: Cell<Option<Instant>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = FrameState]
    struct FrameTarget;

    unsafe impl NSObjectProtocol for FrameTarget {}

    impl FrameTarget {
        #[unsafe(method(frame:))]
        fn frame(&self, display: &CADisplayLink) {
            display.setPaused(true);
            if !self.ivars().pending.replace(false) {return}
            let now = Instant::now();
            // Core Animation and Instant are monotonic; translate only the short
            // interval to the presentation deadline instead of assuming an epoch.
            let until_frame = display.targetTimestamp() - CACurrentMediaTime();
            let time = if until_frame.is_finite() && (0.0..=0.1).contains(&until_frame) {
                now + Duration::from_secs_f64(until_frame)
            } else {now};
            self.ivars().time.set(Some(time));
            self.ivars().window.request_redraw();
        }
    }
);

pub struct Events {
    touches: usize,
    samples: VecDeque<(Instant, (f32, f32))>,
    position: (f32, f32),
    dragged: bool,
    velocity: (f32, f32),
    updated: Option<Instant>,
    observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    volume: Retained<VolumeObserver>,
    _commands: MediaCommands,
}
impl Events {
    pub fn new(_window: &crate::Window, proxy: EventLoopProxy<Output>) -> Self {
        let session = unsafe {AVAudioSession::sharedInstance()};
        let center = NSNotificationCenter::defaultCenter();
        let notifications = unsafe {[
            (AVAudioSessionRouteChangeNotification, AVAudioSessionRouteChangeReasonKey,
                AVAudioSessionRouteChangeReason::OldDeviceUnavailable.0),
            (AVAudioSessionInterruptionNotification, AVAudioSessionInterruptionTypeKey,
                AVAudioSessionInterruptionType::Began.0),
        ]};
        let mut observers = Vec::new();
        for (name, key, pause) in notifications {
            let proxy = proxy.clone();
            let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
                let info = unsafe {notification.as_ref()}.userInfo();
                let value = info.as_ref().and_then(|info| info.objectForKey(key.unwrap()))
                    .and_then(|value| value.downcast::<NSNumber>().ok());
                if value.is_some_and(|value| value.unsignedIntegerValue() == pause) {
                    let _ = proxy.send_event(Output::Input(Input::Media(MediaInput::Pause)));
                }
            });
            observers.push(unsafe {
                center.addObserverForName_object_queue_usingBlock(name, Some(&session), None, &block)
            });
        }
        let volume = VolumeObserver::alloc().set_ivars(proxy.clone());
        let volume: Retained<VolumeObserver> = unsafe {msg_send![super(volume), init]};
        unsafe {
            session.addObserver_forKeyPath_options_context(
                &volume, &NSString::from_str("outputVolume"),
                NSKeyValueObservingOptions::Old | NSKeyValueObservingOptions::New,
                std::ptr::null_mut(),
            );
        }
        Self {
            observers, volume, _commands: MediaCommands::new(proxy),
            touches: 0, samples: VecDeque::new(), position: (0.0, 0.0), dragged: false,
            velocity: (0.0, 0.0), updated: None,
        }
    }

    pub fn process(&mut self, event: WindowEvent, scale: f64) -> Option<WindowEvent> {
        match &event {
            WindowEvent::KeyboardInput {event, ..} if matches!(
                event.logical_key, Key::Named(NamedKey::AudioVolumeUp | NamedKey::AudioVolumeDown)
            ) => return None,
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged {..}
                | WindowEvent::Focused(false) => self.reset_gesture(),
            WindowEvent::Touch(touch) => {
                let position = (
                    (touch.location.x / scale) as f32, (touch.location.y / scale) as f32
                );
                let now = Instant::now();
                match touch.phase {
                    TouchPhase::Started => {
                        self.touches += 1;
                        self.samples.clear();
                        self.dragged = false;
                        self.velocity = (0.0, 0.0);
                        self.updated = None;
                        if self.touches == 1 {
                            self.position = position;
                            self.sample(position, now);
                        }
                    }
                    TouchPhase::Moved if self.touches == 1 && !self.samples.is_empty() => {
                        self.sample(position, now);
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => {
                        if touch.phase == TouchPhase::Ended && self.touches == 1 && !self.samples.is_empty() {
                            self.sample(position, now);
                            let (time, first) = self.samples.front().unwrap();
                            let elapsed = now.duration_since(*time).as_secs_f32();
                            if elapsed >= 0.008 && self.dragged {
                                let velocity = (
                                    (first.0 - position.0) / elapsed, (first.1 - position.1) / elapsed
                                );
                                let speed = velocity.0.hypot(velocity.1);
                                if speed.is_finite() && speed >= 30.0 {
                                    let scale = (8000.0 / speed).min(1.0);
                                    self.velocity = (velocity.0 * scale, velocity.1 * scale);
                                    self.updated = Some(now);
                                }
                            }
                        }
                        if touch.phase == TouchPhase::Cancelled {
                            self.velocity = (0.0, 0.0);
                            self.updated = None;
                        }
                        self.touches = self.touches.saturating_sub(1);
                        self.samples.clear();
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Some(event)
    }
    pub fn suspend(&mut self) {self.reset_gesture();}
    pub async fn next(&mut self) -> Input {std::future::pending().await}
    pub fn animating(&self) -> bool {self.updated.is_some()}
    pub fn frame(&mut self, now: Instant) -> Option<Input> {
        let elapsed = now.checked_duration_since(self.updated?)?.as_secs_f32();
        if elapsed == 0.0 {return None;}
        if elapsed > 0.25 {self.reset_gesture(); return None;}
        let damping = 2.0;
        let remaining = (self.velocity.0.hypot(self.velocity.1) / 5.0).ln() / damping;
        let decay = (-damping * elapsed.min(remaining)).exp();
        let distance = (1.0 - decay) / damping;
        let delta = (self.velocity.0 * distance, self.velocity.1 * distance);
        self.velocity = (self.velocity.0 * decay, self.velocity.1 * decay);
        self.updated = (elapsed < remaining).then_some(now);
        Some(Input::Device(u64::MAX, DeviceInput::Mouse(
            self.position, MouseState::ScrollMomentum(delta.0, delta.1)
        )))
    }
    fn reset_gesture(&mut self) {
        self.touches = 0;
        self.samples.clear();
        self.velocity = (0.0, 0.0);
        self.updated = None;
    }
    fn sample(&mut self, position: (f32, f32), now: Instant) {
        self.dragged |= (position.0 - self.position.0).hypot(position.1 - self.position.1) > 8.0;
        self.samples.push_back((now, position));
        while self.samples.len() > 1
            && now.duration_since(self.samples.front().unwrap().0).as_secs_f32() > 0.1 {
            self.samples.pop_front();
        }
    }
}
impl Drop for Events {
    fn drop(&mut self) {
        let center = NSNotificationCenter::defaultCenter();
        for observer in &self.observers {unsafe {
            center.removeObserver(AsRef::<objc2::runtime::AnyObject>::as_ref(&**observer));
        }}
        unsafe {
            AVAudioSession::sharedInstance().removeObserver_forKeyPath(
                &self.volume, &NSString::from_str("outputVolume"),
            );
        }
    }
}

pub struct Clipboard(Retained<UIPasteboard>);
impl Clipboard {
    pub fn new() -> Self {Self(UIPasteboard::generalPasteboard())}

    pub fn set_with_format(&self, data: &Data, format: &str, bytes: &[u8]) {
        self.set(data);
        unsafe {
            let items = self.0.items();
            let Some(item) = items.firstObject() else {return};
            let item = item.mutableCopy();
            item.setObject_forKey(&NSData::with_bytes(bytes), ProtocolObject::from_ref(&*NSString::from_str(format)));
            self.0.setItems(&NSArray::<NSDictionary<NSString, AnyObject>>::from_slice(&[&item]));
        }
    }

    pub fn format(&self, format: &str) -> Option<Vec<u8>> {
        self.0.dataForPasteboardType(&NSString::from_str(format)).map(|data| data.to_vec())
    }

    pub fn get(&self) -> Option<Data> {
        unsafe {
            if let Some(url) = self.0.URL()
                && url.isFileURL()
                && let Some(path) = url.path()
            {
                return Some(Data::File(PathBuf::from(path.to_string())));
            }
            if let Some(s) = self.0.string() {
                return Some(Data::Text(s.to_string()));
            }
            for ty in self.0.pasteboardTypes().iter() {
                if (AudioType::matches(&ty) || MovieType::matches(&ty))
                    && let Some(data) = self.0.dataForPasteboardType(&ty)
                    && let Ok(media) = Media::read(Cursor::new(data.to_vec()))
                {
                    return Some(Data::Media(media));
                }
            }
            if let Some(i) = self.0.image() && let Some(image) = Clipboard::image(&i) {
                return Some(Data::Image(image));
            }
            None
        }
    }

    pub fn set(&self, data: &Data) {
        unsafe {
            match data {
                Data::Text(text) => {
                    let ns_string = NSString::from_str(text);
                    self.0.setString(Some(&ns_string));
                }
                Data::Image(image) => self.0.setImage(Some(&Clipboard::native_image(image))),
                Data::File(path) => {
                    let path = NSString::from_str(&path.to_string_lossy());
                    self.0.setURL(Some(&NSURL::fileURLWithPath(&path)));
                }
                Data::Media(media) => {
                    let (bytes, ty) = match super::apple::ShareMedia::export(media) {
                        Ok(export) => export,
                        Err(error) => {log::error!("Clipboard export failed: {error}"); return}
                    };
                    let bytes = NSData::with_bytes(&bytes);
                    self.0.setData_forPasteboardType(&bytes, &ty.identifier());
                }
            }
        }
    }
    fn native_image(image: &Image) -> Retained<UIImage> {
        UIImage::imageWithCGImage(&super::apple::ShareMedia::native_image(image))
    }
    fn image(image: &UIImage) -> Option<Image> {
        let image = unsafe {image.CGImage()?};
        Some(super::apple::ShareMedia::image(&image))
    }
}

pub struct Haptics(std::cell::RefCell<Option<Retained<UIImpactFeedbackGenerator>>>);
impl Haptics {
    pub fn new() -> Self {Self(std::cell::RefCell::new(None))}

    pub fn trigger(&self) {
        let mut slot = self.0.borrow_mut();
        if slot.is_none() {
            let root = SafeArea::window().rootViewController().expect("no root view controller");
            let generator = UIImpactFeedbackGenerator::feedbackGeneratorWithStyle_forView(
                UIImpactFeedbackStyle::Medium,
                &root.view().unwrap(),
            );
            generator.prepare();
            *slot = Some(generator);
        }
        slot.as_ref().unwrap().impactOccurred();
    }
}

pub struct Push {
    destination: Option<tokio::sync::watch::Receiver<Option<String>>>,
    previous: Option<String>,
}

impl Push {
    pub fn new() -> Self {Self {destination: None, previous: None}}
    pub fn clear() {
        DispatchQueue::main().exec_async(|| {
            if NSBundle::mainBundle().bundleIdentifier().is_none() {return}
            super::apple::Notifications::clear();
            let center = objc2_user_notifications::UNUserNotificationCenter::currentNotificationCenter();
            center.setBadgeCount_withCompletionHandler(0, Some(&RcBlock::new(|error: *mut NSError| {
                if let Some(error) = unsafe {error.as_ref()} {
                    log::warn!("Could not clear notification badge: {error:?}");
                }
            })));
        });
    }
    pub async fn next(&mut self) -> PushToken {
        if self.destination.is_none() {
            let (sender, receiver) = tokio::sync::oneshot::channel();
            DispatchQueue::main().exec_async(move || {
                let destination = PUSH.with(|push| push.0.as_ref().map(|delegate| {
                    delegate.ivars().destination.subscribe()
                }));
                let _ = sender.send(destination);
            });
            self.destination = receiver.await.unwrap();
        }
        let Some(destination) = self.destination.as_mut() else {
            return futures::future::pending().await
        };
        loop {
            let current = destination.borrow_and_update().clone();
            if let Some(current) = current {
                if self.previous.as_ref() != Some(&current) {
                    self.previous = Some(current.clone());
                    return PushToken::Apns(current)
                }
                destination.changed().await.unwrap();
                continue;
            }
            tokio::select! {
                biased;
                changed = destination.changed() => changed.unwrap(),
                _ = tokio::time::sleep(Duration::from_secs(30)) => {
                    DispatchQueue::main().exec_async(|| PUSH.with(|push| {
                        let delegate = push.0.as_ref().unwrap();
                        if delegate.ivars().destination.borrow().is_none()
                            && delegate.ivars().requested.get().elapsed() >= Duration::from_secs(30) {
                            delegate.ivars().requested.set(Instant::now());
                            UIApplication::sharedApplication(MainThreadMarker::new().unwrap())
                                .registerForRemoteNotifications();
                        }
                    }));
                }
            }
        }
    }
    pub fn notify(proxy: EventLoopProxy<Output>, header: String, body: String) {
        DispatchQueue::main().exec_async(move || {
            let app = UIApplication::sharedApplication(MainThreadMarker::new().unwrap());
            if app.applicationState() == UIApplicationState::Active {
                let _ = proxy.send_event(Output::Input(Input::Notification(header, body)));
            } else {super::apple::Notifications::send(&header, &body);}
        });
    }
}

pub struct Share {
    media: super::apple::ShareMedia,
}
impl Share {
    pub fn new() -> Self {Share{media: super::apple::ShareMedia::new()}}

    /// Opens the system share sheet for a single item.
    /// Must be called on the main thread.
    pub fn share(&self, data: &Data) {
        let item: Retained<_> = match data {
            Data::Text(text) => NSString::from_str(text).into_super(),
            Data::Image(image) => Clipboard::native_image(image).into_super(),
            Data::File(path) => {
                let path = NSString::from_str(&path.to_string_lossy());
                NSURL::fileURLWithPath(&path).into_super()
            }
            Data::Media(_) => {
                let Some(path) = self.media.path(data) else {return};
                let path = path.to_string_lossy();
                NSURL::fileURLWithPath(&NSString::from_str(&path)).into_super()
            }
        };

        let activity_vc = unsafe {
            UIActivityViewController::initWithActivityItems_applicationActivities(
                UIActivityViewController::alloc(MainThreadMarker::new().unwrap()),
                &NSArray::from_retained_slice(&[item.into()]),
                None,
            )
        };

        let mut vc = SafeArea::window().rootViewController().unwrap();
        while let Some(presented) = vc.presentedViewController() {vc = presented;}
        if let Some(popover) = activity_vc.popoverPresentationController() {
            let view = vc.view().unwrap();
            popover.setSourceView(Some(&view));
            popover.setSourceRect(view.bounds());
        }
        vc.presentViewController_animated_completion(&activity_vc, true, None);
    }
}

extern_class!(
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    pub struct PHPickerViewController;
);

impl PHPickerViewController {
    extern_methods!(
        #[unsafe(method(initWithConfiguration:))]
        #[unsafe(method_family = init)]
        pub unsafe fn init_with_configuration(this: Allocated<Self>, configuration: &PHPickerConfiguration) -> Retained<Self>;

        #[unsafe(method(setDelegate:))]
        #[unsafe(method_family = none)]
        pub unsafe fn set_delegate(&self, delegate: Option<&ProtocolObject<dyn PHPickerViewControllerDelegate>>);
    );
}

// objc2-contacts-ui does not expose the iOS contact picker.
#[link(name = "ContactsUI", kind = "framework")]
unsafe extern "C" {}

extern_class!(
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    struct CNContactPickerViewController;
);

impl CNContactPickerViewController {
    extern_methods!(
        #[unsafe(method(new))]
        #[unsafe(method_family = new)]
        fn new(mtm: MainThreadMarker) -> Retained<CNContactPickerViewController>;

        #[unsafe(method(setDelegate:))]
        #[unsafe(method_family = none)]
        fn set_delegate(&self, delegate: Option<&ProtocolObject<dyn CNContactPickerDelegate>>);

        #[unsafe(method(setPredicateForSelectionOfContact:))]
        #[unsafe(method_family = none)]
        fn set_selection_predicate(&self, predicate: Option<&NSPredicate>);
    );
}

extern_protocol!(
    unsafe trait CNContactPickerDelegate: NSObjectProtocol + MainThreadOnly {
        #[optional]
        #[unsafe(method(contactPickerDidCancel:))]
        #[unsafe(method_family = none)]
        fn contact_picker_did_cancel(&self, picker: &CNContactPickerViewController);

        #[optional]
        #[unsafe(method(contactPicker:didSelectContact:))]
        #[unsafe(method_family = none)]
        fn contact_picker_did_select(&self, picker: &CNContactPickerViewController, contact: &CNContact);

        #[optional]
        #[unsafe(method(contactPicker:didSelectContacts:))]
        #[unsafe(method_family = none)]
        fn contact_picker_did_select_many(&self, picker: &CNContactPickerViewController, contacts: &NSArray<CNContact>);
    }
);

impl DeviceContact {
    fn from_native(contact: &CNContact) -> Result<DeviceContact, String> {
        unsafe {
            if !contact.isKeyAvailable(CNContactIdentifierKey) {
                return Err("The selected contact's identifier is unavailable.".into());
            }
            let text = |key: &NSString, getter: unsafe fn(&CNContact) -> Retained<NSString>| {
                if contact.isKeyAvailable(key) {getter(contact).to_string()} else {String::new()}
            };
            let descriptor = CNContactFormatter::descriptorForRequiredKeysForStyle(
                CNContactFormatterStyle::FullName,
            );
            let name = if contact.areKeysAvailable(&NSArray::from_retained_slice(&[descriptor])) {
                CNContactFormatter::stringFromContact_style(contact, CNContactFormatterStyle::FullName)
                    .map(|name| name.to_string()).unwrap_or_default()
            } else {
                [
                    text(CNContactNamePrefixKey, CNContact::namePrefix),
                    text(CNContactGivenNameKey, CNContact::givenName),
                    text(CNContactMiddleNameKey, CNContact::middleName),
                    text(CNContactFamilyNameKey, CNContact::familyName),
                    text(CNContactNameSuffixKey, CNContact::nameSuffix),
                ].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
            };
            let image = if contact.isKeyAvailable(CNContactImageDataKey) {contact.imageData()}
                else {None};
            let image = image.or_else(|| {
                if contact.isKeyAvailable(CNContactThumbnailImageDataKey) {contact.thumbnailImageData()}
                else {None}
            });
            let image = image.map(|image| DataPicker::image(&image)).transpose()
                .map_err(|error| format!("Could not open the photo for {name}: {error}"))?;
            let phones = if contact.isKeyAvailable(CNContactPhoneNumbersKey) {
                contact.phoneNumbers().iter().map(|value| {
                    (DeviceContact::native_label(value.label()), value.value().stringValue().to_string())
                }).collect()
            } else {Vec::new()};
            let emails = if contact.isKeyAvailable(CNContactEmailAddressesKey) {
                contact.emailAddresses().iter().map(|value| {
                    (DeviceContact::native_label(value.label()), value.value().to_string())
                }).collect()
            } else {Vec::new()};
            let addresses = if contact.isKeyAvailable(CNContactPostalAddressesKey) {
                contact.postalAddresses().iter().map(|value| {
                    let address = CNPostalAddressFormatter::stringFromPostalAddress_style(
                        &value.value(), CNPostalAddressFormatterStyle::MailingAddress,
                    );
                    (DeviceContact::native_label(value.label()), address.to_string())
                }).collect()
            } else {Vec::new()};
            let birthday = if contact.isKeyAvailable(CNContactBirthdayKey) {
                contact.birthday().map(|date| {
                    match (u8::try_from(date.day()), u8::try_from(date.month())) {
                        (Ok(day), Ok(month)) => Ok((day, month)),
                        _ => Err("A selected contact's birthday has no valid day and month.".to_string()),
                    }
                }).transpose()?
            } else {None};
            let mut details = Vec::new();
            for (label, value) in [
                ("Last name", text(CNContactFamilyNameKey, CNContact::familyName)),
                ("Company", text(CNContactOrganizationNameKey, CNContact::organizationName)),
                ("Job title", text(CNContactJobTitleKey, CNContact::jobTitle)),
                ("Department", text(CNContactDepartmentNameKey, CNContact::departmentName)),
                ("Nickname", text(CNContactNicknameKey, CNContact::nickname)),
            ] {
                if !value.is_empty() {details.push((label.to_string(), value));}
            }
            if contact.isKeyAvailable(CNContactUrlAddressesKey) {
                for value in contact.urlAddresses().iter() {
                    let label = DeviceContact::native_label(value.label());
                    let label = if label.is_empty() {"Website".into()} else {format!("Website ({label})")};
                    details.push((label, value.value().to_string()));
                }
            }
            Ok(DeviceContact {
                identifier: contact.identifier().to_string(), name, image, phones, emails,
                addresses, birthday, details,
            })
        }
    }

    fn native_label(label: Option<Retained<NSString>>) -> String {
        label.map(|label| unsafe {
            CNLabeledValue::<NSString>::localizedStringForLabel(&label).to_string()
        }).unwrap_or_default()
    }
}

pub struct DataPicker {
    tx: AsyncTx<spsc::List<PickRequest>>,
    delegate: Retained<LibraryPickerDelegate>,
}

impl DataPicker {
    pub fn contacts_available() -> bool {true}

    pub async fn all_contacts() -> Result<Vec<DeviceContact>, String> {
        if unsafe {CNContactStore::authorizationStatusForEntityType(CNEntityType::Contacts)}
            == CNAuthorizationStatus::NotDetermined
        {
            let (tx, rx): (AsyncTx<spsc::One<Option<String>>>, AsyncRx<_>) =
                spsc::build(spsc::One::new());
            let completion = RcBlock::new(move |_: Bool, error: *mut NSError| {
                let error = unsafe {error.as_ref()}
                    .map(|error| error.localizedDescription().to_string());
                let _ = tx.try_send(error);
            });
            let store = unsafe {CNContactStore::new()};
            unsafe {store.requestAccessForEntityType_completionHandler(CNEntityType::Contacts, &completion);}
            let error = rx.recv().await.expect("Contacts permission callback disconnected");
            DataPicker::contacts_access()?;
            if let Some(error) = error {return Err(format!("Could not request Contacts access: {error}"));}
        }
        DataPicker::contacts_access()?;
        let (tx, rx): (AsyncTx<spsc::One<Result<Vec<DeviceContact>, String>>>, AsyncRx<_>) =
            spsc::build(spsc::One::new());
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInitiated,
        ));
        queue.exec_async(move || autoreleasepool(|_| {
            if tx.is_disconnected() {return;}
            let result = (|| unsafe {
                DataPicker::contacts_access()?;
                let mut keys: Vec<Retained<ProtocolObject<dyn CNKeyDescriptor>>> = [
                    CNContactIdentifierKey, CNContactNamePrefixKey, CNContactGivenNameKey,
                    CNContactMiddleNameKey, CNContactFamilyNameKey, CNContactNameSuffixKey,
                    CNContactNicknameKey, CNContactOrganizationNameKey, CNContactDepartmentNameKey,
                    CNContactJobTitleKey, CNContactImageDataKey, CNContactThumbnailImageDataKey,
                    CNContactPhoneNumbersKey, CNContactEmailAddressesKey, CNContactPostalAddressesKey,
                    CNContactBirthdayKey, CNContactUrlAddressesKey,
                ].into_iter().map(|key| ProtocolObject::from_retained(key.retain())).collect();
                keys.push(CNContactFormatter::descriptorForRequiredKeysForStyle(
                    CNContactFormatterStyle::FullName,
                ));
                let request = CNContactFetchRequest::initWithKeysToFetch(
                    CNContactFetchRequest::alloc(), &NSArray::from_retained_slice(&keys),
                );
                request.setUnifyResults(true);
                let contacts = RefCell::new(Ok(Vec::new()));
                let block = RcBlock::new(|contact: NonNull<CNContact>, mut stop: NonNull<Bool>| {
                    if tx.is_disconnected() {
                        *stop.as_mut() = Bool::YES;
                        return;
                    }
                    let item = autoreleasepool(|_| DeviceContact::from_native(contact.as_ref()));
                    let mut result = contacts.borrow_mut();
                    match item {
                        Ok(contact) => result.as_mut().unwrap().push(contact),
                        Err(error) => {
                            *result = Err(error);
                            *stop.as_mut() = Bool::YES;
                        }
                    }
                });
                let store = CNContactStore::new();
                let mut error = None;
                let success = store.enumerateContactsWithFetchRequest_error_usingBlock(
                    &request, Some(&mut error), &block,
                );
                drop(block);
                if !success {
                    let error = error.expect("Contacts enumeration failed without an error");
                    return Err(format!("Could not import contacts: {}", error.localizedDescription()));
                }
                DataPicker::contacts_access()?;
                contacts.into_inner()
            })();
            let _ = tx.try_send(result);
        }));
        rx.recv().await.expect("Contacts import worker disconnected")
    }

    pub fn new() -> Self {
        let mtm = MainThreadMarker::new().expect("main thread");
        let (tx, rx) = spsc::build(spsc::List::new());
        let ivars = PickerIvars {
            rx, current: RefCell::new(None), controller: RefCell::new(None),
        };
        let delegate = LibraryPickerDelegate::alloc(mtm).set_ivars(ivars);
        let delegate: Retained<LibraryPickerDelegate> =
            unsafe { msg_send![super(delegate), init] };
        let center = NSNotificationCenter::defaultCenter();
        for name in unsafe {[
            UIApplicationDidBecomeActiveNotification, UISceneDidActivateNotification,
            UIWindowDidBecomeKeyNotification,
            UIWindowDidBecomeVisibleNotification,
        ]} {
            unsafe {
                center.addObserver_selector_name_object(
                    &delegate, sel!(presenterReady:), Some(name), None,
                );
            }
        }
        DataPicker{tx, delegate}
    }

    pub fn pick<P: Pickable>(&self, hardware: &Hardware) -> Picked<P> {
        let (tx, rx): (AsyncTx<spsc::One<PickResult>>, _) = spsc::build(spsc::One::new());
        self.tx.try_send(P::request(tx)).expect("Picker queue disconnected");
        self.delegate.show();
        Picked::new(rx, hardware)
    }

    pub fn cancel(&self) {self.delegate.cancel();}

    fn contacts_access() -> Result<(), String> {
        match unsafe {CNContactStore::authorizationStatusForEntityType(CNEntityType::Contacts)} {
            CNAuthorizationStatus::Authorized | CNAuthorizationStatus::Limited => Ok(()),
            CNAuthorizationStatus::Denied => Err(
                "Allow Contacts access for this app in Settings, then try importing again."
                    .to_string(),
            ),
            CNAuthorizationStatus::Restricted => Err("Contacts access is restricted on this device.".into()),
            CNAuthorizationStatus::NotDetermined => Err("Allow Contacts access, then try importing again.".into()),
            _ => Err("Contacts access is unavailable.".into()),
        }
    }
}

impl Drop for DataPicker {
    fn drop(&mut self) {
        unsafe {NSNotificationCenter::defaultCenter().removeObserver(&self.delegate);}
        if let Some(state) = self.delegate.ivars().current.borrow_mut().take() {
            match state {
                PickState::Waiting(request) | PickState::Selecting(request) |
                    PickState::Dismissing(request) | PickState::Loading(request) |
                    PickState::Rejected(request, _) | PickState::Alerting(request) => request.cancel(),
            }
        }
        while let Ok(request) = self.delegate.ivars().rx.try_recv() {request.cancel();}
        let controller = self.delegate.ivars().controller.borrow_mut().take();
        if let Some(controller) = controller {
            if let Some(presentation) = controller.presentationController() {
                unsafe {presentation.setDelegate(None);}
            }
            if let Some(picker) = controller.downcast_ref::<UIDocumentPickerViewController>() {
                picker.setDelegate(None);
            }
            if let Some(picker) = controller.downcast_ref::<PHPickerViewController>() {
                unsafe {picker.set_delegate(None);}
            }
            if let Some(picker) = controller.downcast_ref::<CNContactPickerViewController>() {
                picker.set_delegate(None);
            }
            LibraryPickerDelegate::dismiss(&controller, RcBlock::new(|| {}));
        }
    }
}

struct PickerIvars {
    rx: AsyncRx<spsc::List<PickRequest>>,
    current: RefCell<Option<PickState>>,
    controller: RefCell<Option<Retained<UIViewController>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PickerIvars]
    struct LibraryPickerDelegate;

    unsafe impl NSObjectProtocol for LibraryPickerDelegate {
        #[unsafe(method(respondsToSelector:))]
        fn responds_to_selector(&self, selector: Sel) -> bool {
            if selector == sel!(contactPicker:didSelectContacts:)
                || selector == sel!(contactPicker:didSelectContact:)
            {
                self.ivars().current.borrow().as_ref().is_some_and(|state| {
                    matches!(state.request().kind(), PickKind::Contact)
                        && state.request().multiple() == (selector == sel!(contactPicker:didSelectContacts:))
                })
            } else {
                unsafe {msg_send![super(self), respondsToSelector: selector]}
            }
        }
    }

    unsafe impl UIAdaptivePresentationControllerDelegate for LibraryPickerDelegate {
        #[unsafe(method(presentationControllerDidDismiss:))]
        fn presentation_controller_did_dismiss(&self, presentation: &UIPresentationController) {
            let Some(id) = self.claim_selection(&presentation.presentedViewController()) else {return};
            let Some(request) = self.dismissed(&id) else {return};
            request.cancel();
            self.show();
        }
    }

    unsafe impl UIDocumentPickerDelegate for LibraryPickerDelegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn document_picker_did_pick(&self, controller: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
            let Some(id) = self.claim_selection(controller) else {return};
            let delegate = self.retain();
            let urls = urls.retain();
            let completion = RcBlock::new(move || {
                let Some(request) = delegate.dismissed(&id) else {return};
                if request.disconnected() || urls.is_empty() {
                    request.cancel();
                    delegate.show();
                    return;
                }
                *delegate.ivars().current.borrow_mut() = Some(PickState::Loading(request));
                let owner = MainThreadBound::new(Weak::new(&*delegate), delegate.mtm());
                let id = id.clone();
                let current = delegate.ivars().current.borrow();
                let Some(PickState::Loading(request)) = current.as_ref() else {unreachable!()};
                request.load_files(&urls, move |items| {
                    let delegate = owner.into_inner(
                        MainThreadMarker::new().expect("Picker completion off main thread"),
                    );
                    if let Some(delegate) = delegate.load() {delegate.loaded(&id, items);}
                });
            });
            Self::dismiss(controller, completion);
        }

        #[unsafe(method(documentPickerWasCancelled:))]
        fn document_picker_was_cancelled(&self, controller: &UIDocumentPickerViewController) {
            let Some(id) = self.claim_selection(controller) else {return};
            let delegate = self.retain();
            let completion = RcBlock::new(move || {
                let Some(request) = delegate.dismissed(&id) else {return};
                request.cancel();
                delegate.show();
            });
            Self::dismiss(controller, completion);
        }
    }

    impl LibraryPickerDelegate {
        #[unsafe(method(presenterReady:))]
        fn presenter_ready(&self, _notification: &NSNotification) {self.show();}
    }

    unsafe impl PHPickerViewControllerDelegate for LibraryPickerDelegate {
        #[unsafe(method(picker:didFinishPicking:))]
        fn picker_did_finish_picking(&self, picker: &PHPickerViewController, results: &NSArray<PHPickerResult>) {
            let Some(id) = self.claim_selection(picker) else {return};
            let delegate = self.retain();
            let results = results.retain();
            let completion = RcBlock::new(move || {
                let Some(request) = delegate.dismissed(&id) else {return};
                if request.disconnected() || results.is_empty() {
                    request.cancel();
                    delegate.show();
                    return;
                }
                *delegate.ivars().current.borrow_mut() = Some(PickState::Loading(request));
                let owner = MainThreadBound::new(Weak::new(&*delegate), delegate.mtm());
                let id = id.clone();
                let current = delegate.ivars().current.borrow();
                let Some(PickState::Loading(request)) = current.as_ref() else {unreachable!()};
                request.load_photos(&results, move |items| {
                    let delegate = owner.into_inner(
                        MainThreadMarker::new().expect("Picker completion off main thread"),
                    );
                    if let Some(delegate) = delegate.load() {delegate.loaded(&id, items);}
                });
            });
            Self::dismiss(picker, completion);
        }
    }

    unsafe impl CNContactPickerDelegate for LibraryPickerDelegate {
        #[unsafe(method(contactPickerDidCancel:))]
        fn contact_picker_did_cancel(&self, picker: &CNContactPickerViewController) {
            let Some(id) = self.claim_selection(picker) else {return};
            let delegate = self.retain();
            let completion = RcBlock::new(move || {
                let Some(request) = delegate.dismissed(&id) else {return};
                request.cancel();
                delegate.show();
            });
            LibraryPickerDelegate::dismiss(picker, completion);
        }

        #[unsafe(method(contactPicker:didSelectContact:))]
        fn contact_picker_did_select(&self, picker: &CNContactPickerViewController, contact: &CNContact) {
            self.selected_contacts(picker, &NSArray::from_retained_slice(&[contact.retain()]));
        }

        #[unsafe(method(contactPicker:didSelectContacts:))]
        fn contact_picker_did_select_many(&self, picker: &CNContactPickerViewController, contacts: &NSArray<CNContact>) {
            self.selected_contacts(picker, contacts);
        }
    }
);

impl LibraryPickerDelegate {
    fn selected_contacts(&self, picker: &CNContactPickerViewController, contacts: &NSArray<CNContact>) {
        let Some(id) = self.claim_selection(picker) else {return};
        let delegate = self.retain();
        let contacts = contacts.retain();
        let completion = RcBlock::new(move || {
            let Some(mut request) = delegate.dismissed(&id) else {return};
            if request.disconnected() || contacts.is_empty() {
                request.cancel();
                delegate.show();
                return;
            }
            let items = contacts.iter().map(|contact| DeviceContact::from_native(&contact)).collect();
            if let Some(message) = request.accept_contacts(items) {
                *delegate.ivars().current.borrow_mut() = Some(PickState::Rejected(request, message));
            } else {request.finish();}
            delegate.show();
        });
        LibraryPickerDelegate::dismiss(picker, completion);
    }

    fn claim_selection(&self, controller: &UIViewController) -> Option<Arc<()>> {
        if !self.ivars().controller.borrow().as_ref()
            .is_some_and(|active| std::ptr::eq(&**active, controller)) {return None}
        let mut current = self.ivars().current.borrow_mut();
        if !matches!(current.as_ref(), Some(PickState::Selecting(_))) {return None}
        let Some(PickState::Selecting(request)) = current.take() else {unreachable!()};
        let id = request.id();
        *current = Some(PickState::Dismissing(request));
        Some(id)
    }

    fn dismissed(&self, id: &Arc<()>) -> Option<PickRequest> {
        let mut current = self.ivars().current.borrow_mut();
        if !matches!(current.as_ref(), Some(PickState::Dismissing(request)) if request.matches(id)) {
            return None;
        }
        let Some(PickState::Dismissing(request)) = current.take() else {unreachable!()};
        drop(current);
        if let Some(controller) = self.ivars().controller.borrow_mut().take()
            && let Some(picker) = controller.downcast_ref::<CNContactPickerViewController>()
        {picker.set_delegate(None);}
        Some(request)
    }

    fn cancel(&self) {
        let mut current = self.ivars().current.borrow_mut();
        let Some(state) = current.as_ref() else {
            drop(current);
            self.show();
            return;
        };
        if !state.request().disconnected() || matches!(state, PickState::Dismissing(_)) {return}
        let state = current.take().unwrap();
        match state {
            PickState::Selecting(request) | PickState::Alerting(request) => {
                let id = request.id();
                *current = Some(PickState::Dismissing(request));
                drop(current);
                let controller = self.ivars().controller.borrow().as_ref()
                    .expect("Active picker has no view controller").clone();
                let delegate = self.retain();
                let completion = RcBlock::new(move || {
                    let Some(request) = delegate.dismissed(&id) else {return};
                    request.cancel();
                    delegate.show();
                });
                Self::dismiss(&controller, completion);
            }
            PickState::Waiting(request) | PickState::Loading(request) |
                PickState::Rejected(request, _) => {
                drop(current);
                request.cancel();
                self.show();
            }
            PickState::Dismissing(_) => unreachable!(),
        }
    }

    fn dismiss(controller: &UIViewController, completion: RcBlock<dyn Fn()>) {
        let owner = MainThreadBound::new((controller.retain(), completion), controller.mtm());
        DispatchQueue::main().exec_async(move || {
            let (controller, completion) = owner.into_inner(
                MainThreadMarker::new().expect("Picker dismissal off main thread"),
            );
            let dismissing = controller.isBeingDismissed();
            if (dismissing || controller.isBeingPresented())
                && let Some(transition) = controller.transitionCoordinator()
            {
                let finished = RcBlock::new(
                    move |context: std::ptr::NonNull<ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>>| {
                        if dismissing && !unsafe {context.as_ref()}.isCancelled() {
                            completion.call(());
                        } else {Self::dismiss(&controller, completion.clone());}
                    },
                );
                transition.animateAlongsideTransition_completion(None, Some(&finished));
            } else if controller.presentingViewController().is_some() {
                controller.dismissViewControllerAnimated_completion(true, Some(&completion));
            } else {completion.call(());}
        });
    }

    fn loaded(&self, id: &Arc<()>, items: Vec<Result<Data, String>>) {
        let mut current = self.ivars().current.borrow_mut();
        if !matches!(current.as_ref(), Some(PickState::Loading(request)) if request.matches(id)) {
            return;
        }
        let Some(PickState::Loading(mut request)) = current.take() else {unreachable!()};
        drop(current);
        if request.disconnected() {request.cancel();}
        else if let Some(message) = request.accept(items) {
            *self.ivars().current.borrow_mut() = Some(PickState::Rejected(request, message));
        } else {request.finish();}
        self.show();
    }

    fn show(&self) {
        {
            let mut current = self.ivars().current.borrow_mut();
            while current.is_none() {
                let Ok(request) = self.ivars().rx.try_recv() else {return};
                if !request.disconnected() {*current = Some(PickState::Waiting(request));}
            }
        }
        let disconnected = self.ivars().current.borrow().as_ref().unwrap().request().disconnected();
        if disconnected {self.cancel(); return}
        if matches!(self.ivars().current.borrow().as_ref(),
            Some(PickState::Selecting(_) | PickState::Loading(_) |
                PickState::Alerting(_) | PickState::Dismissing(_))) {return}
        let app = UIApplication::sharedApplication(self.mtm());
        if app.applicationState() != UIApplicationState::Active {return}
        let window = app.connectedScenes().into_iter().find_map(|scene| {
            if scene.activationState() != UISceneActivationState::ForegroundActive {return None}
            scene.downcast::<UIWindowScene>().ok()?.keyWindow()
        });
        #[allow(deprecated)]
        let window = window.or_else(|| app.keyWindow().filter(|window| window.windowScene().is_none()));
        let Some(window) = window else {return};
        if window.isHidden() {return}
        let Some(mut presenter) = window.rootViewController() else {return};
        while let Some(presented) = presenter.presentedViewController() {presenter = presented;}
        if presenter.isBeingPresented() || presenter.isBeingDismissed() {
            if let Some(transition) = presenter.transitionCoordinator() {
                let delegate = Weak::new(self);
                let id = self.ivars().current.borrow().as_ref().unwrap().request().id();
                let completion = RcBlock::new(
                    move |_: std::ptr::NonNull<ProtocolObject<dyn UIViewControllerTransitionCoordinatorContext>>| {
                        let Some(delegate) = delegate.load() else {return};
                        let matches = delegate.ivars().current.borrow().as_ref()
                            .is_some_and(|state| state.request().matches(&id));
                        if matches {delegate.show();}
                    },
                );
                transition.animateAlongsideTransition_completion(None, Some(&completion));
            }
            return;
        }
        if presenter.viewIfLoaded().and_then(|view| view.window()).is_none() {return}
        let state = self.ivars().current.borrow_mut().take();
        let request = match state {
            Some(PickState::Waiting(request)) => request,
            Some(PickState::Rejected(request, message)) => {
                let alert = UIAlertController::alertControllerWithTitle_message_preferredStyle(
                    Some(&NSString::from_str("Unable to Open Selection")),
                    Some(&NSString::from_str(&message)), UIAlertControllerStyle::Alert, self.mtm(),
                );
                for (choice, title, style) in [
                    (0, "Choose Again", UIAlertActionStyle::Default),
                    (1, "Use Valid Items", UIAlertActionStyle::Default),
                    (2, "Cancel", UIAlertActionStyle::Cancel),
                ] {
                    if choice == 1 && !request.has_items() {continue}
                    let dialog = Weak::new(&*alert);
                    let delegate = Weak::new(self);
                    let id = request.id();
                    let handler = RcBlock::new(move |_: std::ptr::NonNull<UIAlertAction>| {
                        let Some(delegate) = delegate.load() else {return};
                        let Some(alert) = dialog.load() else {return};
                        if !delegate.ivars().controller.borrow().as_ref()
                            .is_some_and(|active| std::ptr::eq(&**active, &**alert)) {return}
                        let mut current = delegate.ivars().current.borrow_mut();
                        if !matches!(current.as_ref(),
                            Some(PickState::Alerting(request)) if request.matches(&id)) {return}
                        let Some(PickState::Alerting(request)) = current.take() else {unreachable!()};
                        *current = Some(PickState::Dismissing(request));
                        drop(current);
                        let id = id.clone();
                        let completion = RcBlock::new(move || {
                            let Some(request) = delegate.dismissed(&id) else {return};
                            if request.disconnected() {request.cancel();}
                            else {
                                match choice {
                                    0 => *delegate.ivars().current.borrow_mut() =
                                        Some(PickState::Waiting(request)),
                                    1 => request.finish(),
                                    2 => request.cancel(),
                                    _ => unreachable!(),
                                }
                            }
                            delegate.show();
                        });
                        Self::dismiss(&alert, completion);
                    });
                    alert.addAction(&UIAlertAction::actionWithTitle_style_handler(
                        Some(&NSString::from_str(title)), style, Some(&handler), self.mtm(),
                    ));
                }
                *self.ivars().controller.borrow_mut() = Some(alert.clone().into_super());
                *self.ivars().current.borrow_mut() = Some(PickState::Alerting(request));
                presenter.presentViewController_animated_completion(&alert, true, None);
                return;
            }
            None => return,
            _ => unreachable!("An active picker cannot present another picker"),
        };
        if matches!(request.kind(), PickKind::Contact) {
            let picker = CNContactPickerViewController::new(self.mtm());
            picker.set_selection_predicate(Some(&NSPredicate::predicateWithValue(true)));
            self.present(&presenter, &picker, request);
            return;
        }
        if request.documents() {
            let types = request.file_types();
            let picker = UIDocumentPickerViewController::initForOpeningContentTypes_asCopy(
                UIDocumentPickerViewController::alloc(self.mtm()),
                &NSArray::from_retained_slice(&types), true,
            );
            picker.setAllowsMultipleSelection(request.multiple());
            picker.setDelegate(Some(ProtocolObject::from_ref(self)));
            self.present(&presenter, &picker, request);
            return;
        }
        let config = request.photos();
        let picker = unsafe {
            PHPickerViewController::init_with_configuration(
                PHPickerViewController::alloc(self.mtm()), &config,
            )
        };
        unsafe {picker.set_delegate(Some(ProtocolObject::from_ref(self)));}
        self.present(&presenter, &picker, request);
    }

    fn present(&self, presenter: &UIViewController, picker: &UIViewController, request: PickRequest) {
        let presentation = picker.presentationController()
            .expect("Picker has no presentation controller");
        unsafe {presentation.setDelegate(Some(ProtocolObject::from_ref(self)));}
        *self.ivars().controller.borrow_mut() = Some(picker.retain());
        *self.ivars().current.borrow_mut() = Some(PickState::Selecting(request));
        if let Some(picker) = picker.downcast_ref::<CNContactPickerViewController>() {
            picker.set_delegate(Some(ProtocolObject::from_ref(self)));
        }
        presenter.presentViewController_animated_completion(picker, true, None);
    }
}

define_class!(
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = (EventLoopProxy<Output>, Cell<bool>)]
    struct KeyboardAnimation;

    unsafe impl NSObjectProtocol for KeyboardAnimation {}

    impl KeyboardAnimation {
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            let _: () = unsafe {msg_send![super(self), layoutSubviews]};
            // Follow floating keyboard constraints even when no keyboard notification is posted.
            let _ = self.ivars().0.send_event(Output::GeometryChanged);
        }

        #[unsafe(method(frame:))]
        fn frame(&self, display: &CADisplayLink) {
            let (proxy, finished) = self.ivars();
            let _ = proxy.send_event(Output::GeometryChanged);
            if finished.get() && self.layer().animationKeys().is_none_or(|keys| keys.is_empty()) {
                display.setPaused(true);
            }
        }
    }
);

struct Keyboards {
    proxy: EventLoopProxy<Output>,
    inset: Arc<KeyboardInset>,
    view: RefCell<Option<Retained<KeyboardView>>>,
}
impl Drop for Keyboards {
    fn drop(&mut self) {
        if let Some(view) = self.view.get_mut() {
            view.ivars().active.set(false);
            view.setKeyboardDismissMode(UIScrollViewKeyboardDismissMode::None);
            view.addGestureRecognizer(&view.panGestureRecognizer());
            if let Some(window) = view.window() {window.endEditing(true);}
            unsafe {view.setDelegate(None);}
            view.removeFromSuperview();
        }
    }
}

struct KeyboardIvars {
    active: Cell<bool>,
    flushing: Cell<bool>,
    proxy: EventLoopProxy<Output>,
}

define_class!(
    #[unsafe(super(UITextView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = KeyboardIvars]
    struct KeyboardView;

    unsafe impl NSObjectProtocol for KeyboardView {}
    unsafe impl UIGestureRecognizerDelegate for KeyboardView {
        #[unsafe(method(gestureRecognizer:shouldReceiveTouch:))]
        fn receive_touch(&self, gesture: &UIGestureRecognizer, touch: &UITouch) -> bool {
            // A drag beginning in an editor belongs to its scrolling or selection,
            // including when the text is already at the edge of its viewport.
            self.ivars().active.get()
                && std::iter::successors(touch.view(), |view| view.superview()).all(|view| {
                    !view.downcast_ref::<UITextView>().is_some_and(UITextView::isEditable)
                })
                && unsafe {msg_send![super(self), gestureRecognizer: gesture, shouldReceiveTouch: touch]}
        }
    }
    unsafe impl UIScrollViewDelegate for KeyboardView {
        #[unsafe(method(scrollViewDidScroll:))]
        fn scrolled(&self, _view: &UIScrollView) {
            let _ = self.ivars().proxy.send_event(Output::GeometryChanged);
        }
    }
    unsafe impl UITextViewDelegate for KeyboardView {
        #[unsafe(method(textViewDidChange:))]
        fn changed(&self, _view: &UITextView) {self.commit();}
    }
    impl KeyboardView {
        #[unsafe(method_id(hitTest:withEvent:))]
        fn hit_test(&self, _point: CGPoint, _event: Option<&UIEvent>) -> Option<Retained<UIView>> {
            None
        }

        #[unsafe(method(autocorrectionType))]
        fn autocorrection_type(&self) -> UITextAutocorrectionType {UITextAutocorrectionType::No}

        #[unsafe(method(spellCheckingType))]
        fn spell_checking_type(&self) -> UITextSpellCheckingType {UITextSpellCheckingType::No}

        #[unsafe(method(hasText))]
        fn has_text(&self) -> bool {self.ivars().active.get()}

        #[unsafe(method(deleteBackward))]
        fn delete_backward(&self) {
            if self.ivars().active.get() && self.text().is_empty() {
                AppEvents::key(&self.ivars().proxy, crate::inputs::Key::Backspace);
            } else {
                let _: () = unsafe {msg_send![super(self), deleteBackward]};
            }
        }

        #[unsafe(method(unmarkText))]
        fn unmark_text(&self) {
            let _: () = unsafe {msg_send![super(self), unmarkText]};
            self.commit();
        }
    }
);

impl KeyboardView {
    fn commit(&self) {
        if !self.ivars().active.get() || self.ivars().flushing.get()
            || self.markedTextRange().is_some() {return}
        let text = self.text().to_string();
        if text.is_empty() {return}
        self.ivars().flushing.set(true);
        AppEvents::text(&self.ivars().proxy, &text);
        self.setText(None);
        self.ivars().flushing.set(false);
    }
}

#[link(name = "UIKit", kind = "framework")]
unsafe extern "C" {}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = EventLoopProxy<Output>]
    struct VolumeObserver;
    unsafe impl NSObjectProtocol for VolumeObserver {}
    impl VolumeObserver {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn changed(
            &self, _key: Option<&NSString>, _object: Option<&objc2::runtime::AnyObject>,
            change: Option<&NSDictionary<NSString, objc2::runtime::AnyObject>>, _context: *mut std::ffi::c_void,
        ) {
            let Some(change) = change else {return};
            let old = unsafe {change.objectForKey(NSKeyValueChangeOldKey)}
                .and_then(|value| value.downcast::<NSNumber>().ok());
            let new = unsafe {change.objectForKey(NSKeyValueChangeNewKey)}
                .and_then(|value| value.downcast::<NSNumber>().ok());
            if let (Some(old), Some(new)) = (old, new) {
                let (old, new) = (old.floatValue(), new.floatValue());
                let input = if new > old {MediaInput::VolumeUp}
                    else if new < old {MediaInput::VolumeDown} else {return};
                let _ = self.ivars().send_event(Output::Input(Input::Media(input)));
            }
        }
    }
);


struct _Push(Option<Retained<PushDelegate>>);

impl _Push {
    fn new() -> Self {
        let delegate = if NSBundle::mainBundle().bundleIdentifier().is_none() {None} else {
            let mtm = MainThreadMarker::new().unwrap();
            let app = UIApplication::sharedApplication(mtm);
            let previous = unsafe {msg_send![&app, delegate]};
            let delegate = PushDelegate::alloc(mtm).set_ivars(PushIvars {
                previous, destination: tokio::sync::watch::channel(None).0,
                requested: Cell::new(Instant::now()),
            });
            let delegate: Retained<PushDelegate> = unsafe {msg_send![super(delegate), init]};
            let object = ProtocolObject::<dyn UIApplicationDelegate>::from_ref(&*delegate);
            unsafe {let _: () = msg_send![&app, setDelegate: object];}
            super::apple::Notifications::authorize();
            app.registerForRemoteNotifications();
            Some(delegate)
        };
        Self(delegate)
    }
}

impl Drop for _Push {
    fn drop(&mut self) {
        let Some(delegate) = self.0.as_ref() else {return};
        let app = UIApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let current: Option<Retained<AnyObject>> = unsafe {msg_send![&app, delegate]};
        if current.as_ref().is_some_and(|current| {
            std::ptr::addr_eq(Retained::as_ptr(current), Retained::as_ptr(delegate))
        }) {
            let previous = delegate.ivars().previous.as_deref();
            unsafe {let _: () = msg_send![&app, setDelegate: previous];}
        }
    }
}

struct PushIvars {
    previous: Option<Retained<AnyObject>>,
    destination: tokio::sync::watch::Sender<Option<String>>,
    requested: Cell<Instant>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MaverickPushDelegate"]
    #[thread_kind = MainThreadOnly]
    #[ivars = PushIvars]
    struct PushDelegate;

    unsafe impl NSObjectProtocol for PushDelegate {
        #[unsafe(method(respondsToSelector:))]
        fn responds_to_selector(&self, selector: Sel) -> bool {
            let responds: bool = unsafe {msg_send![super(self), respondsToSelector: selector]};
            responds || self.ivars().previous.as_ref().is_some_and(|previous| {
                unsafe {msg_send![previous, respondsToSelector: selector]}
            })
        }
    }

    impl PushDelegate {
        #[unsafe(method_id(forwardingTargetForSelector:))]
        fn forwarding_target(&self, _selector: Sel) -> Option<Retained<AnyObject>> {
            self.ivars().previous.clone()
        }
    }

    unsafe impl UIApplicationDelegate for PushDelegate {
        #[unsafe(method(application:didRegisterForRemoteNotificationsWithDeviceToken:))]
        fn registered(&self, application: &UIApplication, token: &NSData) {
            let destination = hex::encode(token.to_vec());
            self.ivars().destination.send_replace(Some(destination));
            if let Some(previous) = &self.ivars().previous {
                let selector =
                    objc2::sel!(application:didRegisterForRemoteNotificationsWithDeviceToken:);
                let responds: bool = unsafe {msg_send![previous, respondsToSelector: selector]};
                if responds {
                    unsafe {
                        let _: () = msg_send![
                            previous, application: application,
                            didRegisterForRemoteNotificationsWithDeviceToken: token,
                        ];
                    }
                }
            }
        }

        #[unsafe(method(application:didFailToRegisterForRemoteNotificationsWithError:))]
        fn failed(&self, application: &UIApplication, error: &NSError) {
            self.ivars().destination.send_replace(None);
            if let Some(previous) = &self.ivars().previous {
                let selector =
                    objc2::sel!(application:didFailToRegisterForRemoteNotificationsWithError:);
                let responds: bool = unsafe {msg_send![previous, respondsToSelector: selector]};
                if responds {
                    unsafe {
                        let _: () = msg_send![
                            previous, application: application,
                            didFailToRegisterForRemoteNotificationsWithError: error,
                        ];
                    }
                }
            }
        }
    }
);

struct LinkIvars {
    previous: Option<Retained<AnyObject>>,
    receive: RefCell<Option<Rc<dyn Fn(&str) -> bool>>>,
    pending: RefCell<VecDeque<String>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MaverickLinkDelegate"]
    #[thread_kind = MainThreadOnly]
    #[ivars = LinkIvars]
    struct MaverickLinkDelegate;

    unsafe impl NSObjectProtocol for MaverickLinkDelegate {
        #[unsafe(method(respondsToSelector:))]
        fn responds_to_selector(&self, selector: Sel) -> bool {
            let responds: bool = unsafe {msg_send![super(self), respondsToSelector: selector]};
            responds || self.ivars().previous.as_ref().is_some_and(|previous| {
                unsafe {msg_send![previous, respondsToSelector: selector]}
            })
        }
    }
    unsafe impl UIApplicationDelegate for MaverickLinkDelegate {}

    impl MaverickLinkDelegate {
        #[unsafe(method_id(forwardingTargetForSelector:))]
        fn forwarding_target(&self, _selector: Sel) -> Option<Retained<AnyObject>> {
            self.ivars().previous.clone()
        }

        #[unsafe(method(application:openURL:options:))]
        fn open_url(&self, app: &UIApplication, url: &NSURL, options: &NSDictionary<NSString, AnyObject>) -> bool {
            if self.accept_url(url) {true}
            else if let Some(previous) = self.ivars().previous.as_ref() {
                let responds: bool = unsafe {msg_send![previous, respondsToSelector:
                    objc2::sel!(application:openURL:options:)]};
                responds && unsafe {msg_send![previous, application: app, openURL: url, options: options]}
            } else {false}
        }

        #[unsafe(method(application:continueUserActivity:restorationHandler:))]
        fn continue_activity(&self, app: &UIApplication, activity: &NSUserActivity,
            restoration: &DynBlock<dyn Fn(*mut NSArray)>) -> bool {
            if self.accept_activity(activity) {
                true
            } else if let Some(previous) = self.ivars().previous.as_ref() {
                let responds: bool = unsafe {msg_send![previous, respondsToSelector:
                    objc2::sel!(application:continueUserActivity:restorationHandler:)]};
                responds && unsafe {msg_send![previous, application: app,
                    continueUserActivity: activity, restorationHandler: restoration]}
            } else {false}
        }
    }
);

impl MaverickLinkDelegate {
    fn current(mtm: MainThreadMarker) -> Option<Retained<Self>> {
        let app = UIApplication::sharedApplication(mtm);
        let mut current: Option<Retained<AnyObject>> = unsafe {msg_send![&app, delegate]};
        // objc2 validates methods before Objective-C forwarding can run. Walk
        // our push wrappers directly instead of messaging a forwarded selector.
        while let Some(delegate) = current {
            if let Some(bridge) = delegate.downcast_ref::<Self>() {return Some(bridge.retain());}
            current = delegate.downcast_ref::<PushDelegate>()?.ivars().previous.clone();
        }
        None
    }

    fn accept_activity(&self, activity: &NSUserActivity) -> bool {
        activity.activityType().to_string() == "NSUserActivityTypeBrowsingWeb"
            && activity.webpageURL().is_some_and(|url| self.accept_url(&url))
    }

    fn accept_url(&self, url: &NSURL) -> bool {
        let Some(url) = url.absoluteString() else {return false};
        let url = url.to_string();
        let receive = self.ivars().receive.borrow().clone();
        if let Some(receive) = receive {return receive(&url);}
        // UIKit can deliver the launch URL before the application instance exists.
        // Validation remains the application's responsibility when it attaches.
        let mut pending = self.ivars().pending.borrow_mut();
        if pending.len() == 16 {return false;}
        pending.push_back(url);
        true
    }

    fn listen(&self, receive: Rc<dyn Fn(&str) -> bool>) {
        *self.ivars().receive.borrow_mut() = Some(receive.clone());
        let pending = std::mem::take(&mut *self.ivars().pending.borrow_mut());
        for url in pending {receive(&url);}
    }
}

// UIKit owns this delegate for each configured scene. Winit observes the scene's
// connection and lifecycle notifications and owns its window/rendering state.
// Invitations continue through the runtime-owned app-link bridge, including
// while the application is still being constructed after a cold launch.
define_class!(
    #[unsafe(super(UIResponder, NSObject))]
    #[name = "MaverickSceneDelegate"]
    #[thread_kind = MainThreadOnly]
    struct MaverickSceneDelegate;

    unsafe impl NSObjectProtocol for MaverickSceneDelegate {}
    unsafe impl UIWindowSceneDelegate for MaverickSceneDelegate {}
    unsafe impl UISceneDelegate for MaverickSceneDelegate {
        #[unsafe(method(scene:willConnectToSession:options:))]
        fn connect(&self, _scene: &UIScene, _session: &UISceneSession,
            options: &UISceneConnectionOptions) {
            let Some(bridge) = MaverickLinkDelegate::current(self.mtm()) else {return};
            // An ordinary launch may supply nil despite UIKit's nonnull headers.
            let contexts: Option<Retained<NSSet<UIOpenURLContext>>> = unsafe {msg_send![options, URLContexts]};
            let activities: Option<Retained<NSSet<NSUserActivity>>> = unsafe {msg_send![options, userActivities]};
            if let Some(contexts) = contexts {
                for context in contexts {bridge.accept_url(&context.URL());}
            }
            if let Some(activities) = activities {
                for activity in activities {bridge.accept_activity(&activity);}
            }
        }

        #[unsafe(method(scene:openURLContexts:))]
        fn open_urls(&self, _scene: &UIScene, contexts: &NSSet<UIOpenURLContext>) {
            let Some(bridge) = MaverickLinkDelegate::current(self.mtm()) else {return};
            for context in contexts {bridge.accept_url(&context.URL());}
        }

        #[unsafe(method(scene:continueUserActivity:))]
        fn continue_activity(&self, _scene: &UIScene, activity: &NSUserActivity) {
            if let Some(bridge) = MaverickLinkDelegate::current(self.mtm()) {
                bridge.accept_activity(activity);
            }
        }
    }
);

/// Owns the iOS launch observer and forwarding delegate for one runtime.
/// Keep this guard alive until the event loop returns; no global app state is used.
pub struct AppLinks {
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    delegate: Rc<RefCell<Option<Retained<MaverickLinkDelegate>>>>,
}

impl AppLinks {
    pub fn available() -> bool {true}

    /// Observe launch before starting Maverick OS, without creating UIApplication.
    /// Incoming URLs wait in the native bridge until the app calls `listen`.
    pub fn prepare() -> Self {
        MainThreadMarker::new().expect("App links must be prepared on the main thread");
        // Info.plist names this Objective-C class. Register it before UIKit reads
        // the scene configuration; no UIApplication instance is created here.
        let _ = MaverickSceneDelegate::class();
        let delegate = Rc::new(RefCell::new(None));
        let slot = delegate.clone();
        let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
            let mtm = MainThreadMarker::new().expect("UIKit launch must run on the main thread");
            let app = UIApplication::sharedApplication(mtm);
            let previous: Option<Retained<AnyObject>> = unsafe {msg_send![&app, delegate]};
            let bridge = MaverickLinkDelegate::alloc(mtm).set_ivars(LinkIvars {
                previous, receive: RefCell::new(None), pending: RefCell::new(VecDeque::new()),
            });
            let bridge: Retained<MaverickLinkDelegate> = unsafe {msg_send![super(bridge), init]};
            unsafe {app.setDelegate(Some(ProtocolObject::from_ref(&*bridge)));}
            *slot.borrow_mut() = Some(bridge.clone());

            let notification = unsafe {notification.as_ref()};
            if let Some(info) = notification.userInfo() {
                let key = NSString::from_str("UIApplicationLaunchOptionsURLKey");
                if let Some(value) = info.objectForKey(&key) {
                    if let Some(url) = value.downcast_ref::<NSURL>() {bridge.accept_url(url);}
                }
            }
        });
        let observer = unsafe {NSNotificationCenter::defaultCenter()
            .addObserverForName_object_queue_usingBlock(
                Some(UIApplicationDidFinishLaunchingNotification), None, None, &block)};
        Self {observer, delegate}
    }

    /// Attach an instance-owned receiver after launch, typically from the app's UI
    /// constructor. A closure may capture a clone of the app's invitation inbox.
    /// The callback runs on the main thread; keep it brief and do not panic.
    /// Return false to forward a live URL to the previous application delegate.
    pub fn listen(receive: impl Fn(&str) -> bool + 'static) {
        let mtm = MainThreadMarker::new().expect("App links must be attached on the main thread");
        let delegate = MaverickLinkDelegate::current(mtm)
            .expect("Prepare app links before starting Maverick OS");
        delegate.listen(Rc::new(receive));
    }
}

impl Drop for AppLinks {
    fn drop(&mut self) {
        unsafe {NSNotificationCenter::defaultCenter().removeObserver(AsRef::<AnyObject>::as_ref(&*self.observer));}
        let Some(delegate) = self.delegate.borrow_mut().take() else {return};
        delegate.ivars().receive.borrow_mut().take();
        let app = UIApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let current: Option<Retained<AnyObject>> = unsafe {msg_send![&app, delegate]};
        if current.as_ref().is_some_and(|current| {
            std::ptr::addr_eq(Retained::as_ptr(current), Retained::as_ptr(&delegate))
        }) {
            let previous = delegate.ivars().previous.as_deref();
            unsafe {let _: () = msg_send![&app, setDelegate: previous];}
        }
    }
}
