use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use gpui::{BackgroundExecutor, ForegroundExecutor};
use lectio_core::dubbing::{
    self, DEFAULT_VOICE_MODEL, DubbingSettings, Failure, TEXT_PROVIDERS, Voice,
};
use lectio_core::library::Library;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_avf_audio::{
    AVAudioPlayer, AVAudioPlayerDelegate, AVAudioSession, AVAudioSessionCategoryPlayback,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSData, NSError, NSString};
use objc2_ui_kit::{
    NSLineBreakMode, NSObjectUIAccessibility, NSTextAlignment, UIActivityIndicatorView,
    UIActivityIndicatorViewStyle, UIAlertAction, UIAlertActionStyle, UIAlertController,
    UIAlertControllerStyle, UIButton, UIButtonConfiguration, UIColor, UIControlEvents,
    UICornerConfiguration, UIFont, UIFontWeightMedium, UIFontWeightRegular, UIFontWeightSemibold,
    UIGlassEffect, UIGlassEffectStyle, UIImageView, UIKeyboardType, UILabel,
    UILayoutConstraintAxis, UIMenu, UIMenuElement, UIMenuElementAttributes, UIMenuElementState,
    UIMenuOptions, UIModalPresentationStyle, UIReturnKeyType, UIScrollView, UIStackView,
    UIStackViewAlignment, UISwitch, UITextAutocapitalizationType, UITextAutocorrectionType,
    UITextField, UIView, UIViewAutoresizing, UIViewContentMode, UIViewController,
    UIVisualEffectView,
};

use crate::localization::tr;
use crate::native::{action, field_text, glass_configuration, label, set_text_input_trait, symbol};
use crate::shell::appearance_color;
use crate::store::{
    Tone, action_row, activate, alert, caption, close_item, horizontal, ink, insets, menu_item,
    nav_row, navigation, padded, page, page_color, read_secret, remove_content, remove_secret,
    section, subpage, value_row, vertical, write_secret,
};

const TEXT_SERVICE: &str = "com.gokwok.lectio.dubbing.text";
const VOICE_SERVICE: &str = "com.gokwok.lectio.dubbing.voice";
const VOICE_ACCOUNT: &str = "elevenlabs";

/// (模型 id, 名称, 版本, 一句话, 标签)。说法照 ElevenLabs 应用里的模型卡片。
const VOICE_MODELS: [(&str, &str, &str, &str, &str); 5] = [
    (
        DEFAULT_VOICE_MODEL,
        "Eleven v4",
        "v4",
        "Fastest and most emotive. Performs the audio tags in a script.",
        "Recommended",
    ),
    (
        "eleven_v4_turbo",
        "Eleven v4 Turbo",
        "v4",
        "Lower-latency v4. Also performs audio tags.",
        "Fast",
    ),
    (
        "eleven_v3",
        "Eleven v3",
        "v3",
        "Expressive. Performs the audio tags in a script.",
        "Expressive",
    ),
    (
        "eleven_multilingual_v2",
        "Eleven Multilingual v2",
        "v2",
        "Lifelike, stable multilingual speech.",
        "High Quality",
    ),
    (
        "eleven_flash_v2_5",
        "Eleven Flash v2.5",
        "v2.5",
        "Ultra-low latency, multilingual.",
        "Fastest",
    ),
];

thread_local! {
    static AUDIO_DELEGATE: Retained<AudioDelegate> = unsafe { msg_send![AudioDelegate::alloc(), init] };
    static PREVIEW: RefCell<Option<Preview>> = const { RefCell::new(None) };
}

struct Preview {
    id: String,
    audio: Retained<AVAudioPlayer>,
    page: std::rc::Weak<Page>,
}

/// 配音设置页要的东西：书库在哪、跑网络请求的执行器、改了设置后让打开它的页面重画。
pub(crate) struct Pages {
    pub library: PathBuf,
    pub background: BackgroundExecutor,
    pub foreground: ForegroundExecutor,
    pub changed: Rc<dyn Fn()>,
}

impl Pages {
    fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(T) + 'static,
    ) {
        let task = self.background.spawn(async move { work() });
        self.foreground
            .spawn(async move { done(task.await) })
            .detach();
    }

    fn save(&self, change: impl FnOnce(&mut DubbingSettings)) {
        let mut settings = stored_settings(&self.library);
        change(&mut settings);
        let saved = Library::open(&self.library)
            .and_then(|library| library.save_dubbing_settings(&settings));
        if let Err(error) = saved {
            eprintln!("lectio: 保存配音设置失败：{error:#}");
        }
    }
}

pub(crate) fn stored_settings(library: &Path) -> DubbingSettings {
    Library::open(library)
        .and_then(|library| library.dubbing_settings())
        .unwrap_or_else(|_| DubbingSettings {
            text_base: None,
            text_model: None,
            voice_model: DEFAULT_VOICE_MODEL.to_owned(),
            voice_id: None,
            voice_name: None,
            scene: true,
            scene_listening: false,
        })
}

pub(crate) fn style_name(scene: bool) -> String {
    tr(if scene {
        "Scene Dubbing"
    } else {
        "Plain Dubbing"
    })
}

/// 情景配音要文本模型（连同它的 Key）和会演语气标签的语音模型，缺一样就只能照原文念。
pub(crate) fn scene_ready(settings: &DubbingSettings) -> bool {
    dubbing::performs_tags(&settings.voice_model)
        && settings.text_model.is_some()
        && settings.text_base.as_deref().and_then(text_key).is_some()
}

/// 文本模型的 Key 按接口地址分开存：换了服务商不会把上一家的 Key 发给下一家。
pub(crate) fn text_key(base: &str) -> Option<String> {
    let bytes = read_secret(TEXT_SERVICE, base).ok()??;
    String::from_utf8(bytes).ok().filter(|key| !key.is_empty())
}

pub(crate) fn voice_key() -> Option<String> {
    let bytes = read_secret(VOICE_SERVICE, VOICE_ACCOUNT).ok()??;
    String::from_utf8(bytes).ok().filter(|key| !key.is_empty())
}

pub(crate) struct ListeningDirector {
    pub(crate) voice: String,
    base: String,
    key: String,
    model: String,
}

impl ListeningDirector {
    pub(crate) fn configured(settings: &DubbingSettings) -> Option<Self> {
        if !settings.scene_listening || !dubbing::performs_tags(&settings.voice_model) {
            return None;
        }
        let base = settings.text_base.clone()?;
        let key = text_key(&base)?;
        Some(Self {
            voice: settings
                .voice_name
                .clone()
                .unwrap_or_else(|| "Narrator".to_owned()),
            base,
            key,
            model: settings.text_model.clone()?,
        })
    }

    pub(crate) fn write(&self, prompt: &str) -> Result<String, Failure> {
        dubbing::write_script(
            &self.base,
            &self.key,
            &self.model,
            prompt,
            std::time::Duration::from_secs(15),
        )
    }
}

fn voice_model_name(model: &str) -> &str {
    VOICE_MODELS
        .iter()
        .find(|(id, ..)| *id == model)
        .map_or(model, |(_, name, ..)| name)
}

fn failure_text(failure: &Failure) -> String {
    match failure {
        Failure::InvalidKey => tr("The API key is invalid."),
        Failure::Busy => tr("The service is busy. Try again in a moment."),
        Failure::Unreachable => tr("Couldn’t connect. Check your connection and try again."),
        Failure::Rejected(message) => message.clone(),
        Failure::Malformed => tr("The service sent an unexpected reply."),
    }
}

pub(crate) fn account_sections(
    owner: &UIViewController,
    pages: Rc<Pages>,
) -> [Retained<UIStackView>; 2] {
    let mtm = owner.mtm();
    let settings = stored_settings(&pages.library);
    let text_value = match (&settings.text_base, &settings.text_model) {
        (Some(base), Some(model)) if text_key(base).is_some() => model.clone(),
        _ => tr("Not Set"),
    };
    let voice_value = if voice_key().is_some() && settings.voice_id.is_some() {
        voice_model_name(&settings.voice_model).to_owned()
    } else {
        tr("Not Set")
    };
    let weak = Weak::from(owner);
    let text_pages = pages.clone();
    let text = nav_row(
        "text.quote",
        &tr("Text Model"),
        &text_value,
        mtm,
        move || {
            if let Some(owner) = weak.load() {
                open_page(
                    &owner,
                    &tr("Text Model"),
                    text_pages.clone(),
                    None,
                    draw_text,
                );
            }
        },
    );
    let weak = Weak::from(owner);
    let voice_pages = pages.clone();
    let voice = nav_row(
        "waveform",
        &tr("Voice Model"),
        &voice_value,
        mtm,
        move || {
            if let Some(owner) = weak.load() {
                open_page(
                    &owner,
                    &tr("Voice Model"),
                    voice_pages.clone(),
                    None,
                    draw_voice,
                );
            }
        },
    );
    let style = nav_row(
        "theatermasks",
        &tr("Dubbing Style"),
        &style_name(settings.scene),
        mtm,
        || {},
    );
    let choices = [
        (
            true,
            "Reads what comes before and after, then performs it with tone, breath and pauses.",
        ),
        (false, "Reads the text as written, without the text model."),
    ]
    .map(|(scene, detail)| {
        let pages = pages.clone();
        let item = menu_item(&style_name(scene), "", mtm, move || {
            pages.save(|settings| settings.scene = scene);
            (pages.changed)();
        });
        item.setSubtitle(Some(&NSString::from_str(&tr(detail))));
        if settings.scene == scene {
            item.setState(UIMenuElementState::On);
        }
        item.into_super()
    });
    if let Ok(button) = style.clone().downcast::<UIButton>() {
        button.setMenu(Some(&UIMenu::menuWithChildren(
            &NSArray::from_retained_slice(&choices),
            mtm,
        )));
        button.setShowsMenuAsPrimaryAction(true);
    }
    let group = section(&tr("Dubbing"), &[text, voice, style], mtm);
    let listening = section(
        &tr("Listening"),
        &[scene_listening_row(owner, pages, &settings)],
        mtm,
    );
    let ready = scene_ready(&settings);
    if settings.scene && !ready {
        group.addArrangedSubview(&note(
            &tr("Scene dubbing needs a text model and Eleven v3 or v4. Until then, passages are read as written."),
            mtm,
        ));
    }
    if settings.scene_listening && !ready {
        listening.addArrangedSubview(&note(
            &tr("Dramatized listening needs a text model and Eleven v3 or v4. Until then, passages are read as written."),
            mtm,
        ));
    }
    [group, listening]
}

fn scene_listening_row(
    owner: &UIViewController,
    pages: Rc<Pages>,
    settings: &DubbingSettings,
) -> Retained<UIView> {
    let mtm = owner.mtm();
    let title = tr("Dramatized Listening");
    let row = horizontal(16.0, mtm);
    row.setAlignment(UIStackViewAlignment::Center);
    row.setDirectionalLayoutMargins(insets(12.0, 18.0, 12.0, 18.0));
    row.setLayoutMarginsRelativeArrangement(true);
    let title_label = label(&title, 17.0, unsafe { UIFontWeightRegular }, &ink(), mtm);
    title_label.setNumberOfLines(0);
    title_label.setIsAccessibilityElement(false, mtm);
    row.addArrangedSubview(&title_label);
    let switch = UISwitch::new(mtm);
    switch.setOn(settings.scene_listening);
    switch.setAccessibilityLabel(Some(&NSString::from_str(&title)), mtm);
    switch.setContentHuggingPriority_forAxis(751.0, UILayoutConstraintAxis::Horizontal);
    switch
        .setContentCompressionResistancePriority_forAxis(751.0, UILayoutConstraintAxis::Horizontal);
    row.addArrangedSubview(&switch);
    let control = Weak::from_retained(&switch);
    let owner = Weak::from(owner);
    switch.addAction_forControlEvents(
        &action(move || {
            let (Some(control), Some(owner)) = (control.load(), owner.load()) else { return };
                let enabling = control.isOn();
                control.setOn_animated(!enabling, true);
                if !enabling {
                save_scene_listening(&owner, &pages, false);
                return;
            }
            let dialog = UIAlertController::alertControllerWithTitle_message_preferredStyle(
                Some(&NSString::from_str(&tr("Enable Dramatized Listening?"))),
                Some(&NSString::from_str(&tr("Each passage and its surrounding text are sent to your text model. Listening to a whole book can result in substantial additional API charges."))),
                UIAlertControllerStyle::Alert,
                mtm,
            );
            dialog.addAction(&UIAlertAction::actionWithTitle_style_handler(
                Some(&NSString::from_str(&tr("Cancel"))), UIAlertActionStyle::Cancel, None, mtm,
            ));
            let pages = pages.clone();
            let presenter = Weak::from(&*owner);
            let enable = RcBlock::new(move |_: NonNull<UIAlertAction>| {
                if let Some(presenter) = presenter.load() {
                    save_scene_listening(&presenter, &pages, true);
                }
            });
            dialog.addAction(&UIAlertAction::actionWithTitle_style_handler(
                Some(&NSString::from_str(&tr("Enable"))), UIAlertActionStyle::Default, Some(&enable), mtm,
            ));
            crate::store::modal(&owner, &dialog, None);
        }, mtm),
        UIControlEvents::ValueChanged,
    );
    row.into_super()
}

fn save_scene_listening(owner: &UIViewController, pages: &Pages, enabled: bool) {
    let result = Library::open(&pages.library).and_then(|library| {
        let mut settings = library.dubbing_settings()?;
        settings.scene_listening = enabled;
        library.save_dubbing_settings(&settings)
    });
    if result.is_ok() {
        (pages.changed)();
    } else {
        alert(
            owner,
            &tr("Couldn’t Save"),
            &tr("The listening setting couldn’t be saved."),
        );
    }
}

/// 一页配音设置。行上的回调各持一份 `Rc<Page>`，页面只弱引用自己的视图，所以页面关掉后一起释放。
struct Page {
    pages: Rc<Pages>,
    controller: Weak<UIViewController>,
    content: Weak<UIStackView>,
    parent: Option<Rc<Page>>,
    draw: fn(&Rc<Page>, &UIStackView),
    listed: RefCell<Listed>,
}

enum Listed {
    Loading,
    Models(Result<Vec<String>, Failure>),
    Voices(Result<Vec<Voice>, Failure>),
}

fn open_page(
    owner: &UIViewController,
    title: &str,
    pages: Rc<Pages>,
    parent: Option<Rc<Page>>,
    draw: fn(&Rc<Page>, &UIStackView),
) -> Rc<Page> {
    let (controller, content) = subpage(owner, title);
    let page = Rc::new(Page {
        pages,
        controller: Weak::from(&*controller),
        content: Weak::from(&*content),
        parent,
        draw,
        listed: RefCell::new(Listed::Loading),
    });
    redraw(&page);
    page
}

fn redraw(page: &Rc<Page>) {
    let Some(content) = page.content.load() else {
        return;
    };
    remove_content(&content);
    (page.draw)(page, &content);
}

/// 设置改了：这一页和它上面的几页都按新设置重画，账户页也是。
fn changed(page: &Rc<Page>) {
    let mut at = Some(page);
    while let Some(current) = at {
        redraw(current);
        at = current.parent.as_ref();
    }
    (page.pages.changed)();
}

fn with_controller(page: &Rc<Page>, then: impl FnOnce(&UIViewController)) {
    if let Some(controller) = page.controller.load() {
        then(&controller);
    }
}

fn draw_text(page: &Rc<Page>, content: &UIStackView) {
    let mtm = content.mtm();
    let settings = stored_settings(&page.pages.library);
    let provider_name = match &settings.text_base {
        None => tr("None"),
        Some(base) => TEXT_PROVIDERS
            .iter()
            .find(|(_, preset)| preset == base)
            .map_or_else(|| host(base), |(name, _)| (*name).to_owned()),
    };
    let provider = nav_row("server.rack", &tr("Provider"), &provider_name, mtm, || {});
    let mut items: Vec<Retained<UIMenuElement>> = Vec::new();
    for (name, base) in TEXT_PROVIDERS {
        let page = page.clone();
        items.push(
            menu_item(name, "", mtm, move || {
                page.pages.save(|settings| {
                    if settings.text_base.as_deref() != Some(base) {
                        settings.text_base = Some(base.to_owned());
                        settings.text_model = None;
                    }
                });
                changed(&page);
            })
            .into_super(),
        );
    }
    let custom_page = page.clone();
    items.push(
        menu_item(&tr("Custom Address…"), "link", mtm, move || {
            custom_address(&custom_page);
        })
        .into_super(),
    );
    if settings.text_base.is_some() {
        let page = page.clone();
        let off = menu_item(&tr("Turn Off"), "xmark.circle", mtm, move || {
            page.pages.save(|settings| {
                settings.text_base = None;
                settings.text_model = None;
            });
            changed(&page);
        });
        off.setAttributes(UIMenuElementAttributes::Destructive);
        items.push(off.into_super());
    }
    if let Ok(button) = provider.clone().downcast::<UIButton>() {
        button.setMenu(Some(&UIMenu::menuWithChildren(
            &NSArray::from_retained_slice(&items),
            mtm,
        )));
        button.setShowsMenuAsPrimaryAction(true);
    }

    let saved = settings.text_base.as_deref().and_then(text_key).is_some();
    let key_page = page.clone();
    let base = settings.text_base.clone();
    let key = nav_row(
        "key",
        &tr("API Key"),
        &tr(if saved { "Saved" } else { "Not Set" }),
        mtm,
        move || {
            let page = key_page.clone();
            let Some(base) = base.clone() else {
                with_controller(&page, |controller| {
                    alert(
                        controller,
                        &tr("Choose a Provider"),
                        &tr("Pick a provider before adding its API key."),
                    );
                });
                return;
            };
            let target = page.clone();
            with_controller(&page, |controller| {
                key_prompt(controller, &tr("API Key"), saved, move |key| {
                    let result = match &key {
                        Some(key) => write_secret(TEXT_SERVICE, &base, key.as_bytes()),
                        None => remove_secret(TEXT_SERVICE, &base),
                    };
                    if result.is_err()
                        && let Some(controller) = target.controller.load()
                    {
                        alert(
                            &controller,
                            &tr("Couldn’t Save"),
                            &tr("The API key couldn’t be saved in Keychain."),
                        );
                    }
                    changed(&target);
                });
            });
        },
    );
    content.addArrangedSubview(&section(&tr("Service"), &[provider, key], mtm));

    let model_page = page.clone();
    let model = nav_row(
        "cpu",
        &tr("Model"),
        &settings.text_model.clone().unwrap_or_else(|| tr("Not Set")),
        mtm,
        move || {
            let page = model_page.clone();
            let settings = stored_settings(&page.pages.library);
            let Some((key, base)) = settings
                .text_base
                .and_then(|base| Some((text_key(&base)?, base)))
            else {
                with_controller(&page, |controller| {
                    alert(
                        controller,
                        &tr("Add an API Key"),
                        &tr("Choose a provider and add its API key to see its models."),
                    );
                });
                return;
            };
            let Some(controller) = page.controller.load() else {
                return;
            };
            let list = open_page(
                &controller,
                &tr("Model"),
                page.pages.clone(),
                Some(page.clone()),
                draw_models,
            );
            fetch_models(&list, base, key);
        },
    );
    let group = section(&tr("Model"), &[model], mtm);
    group.addArrangedSubview(&note(
        &tr("For scene dubbing, the text model reads what comes before and after a passage and writes a script with audio tags for tone, breath and pauses. Plain dubbing skips this step."),
        mtm,
    ));
    content.addArrangedSubview(&group);
}

fn host(base: &str) -> String {
    url::Url::parse(base)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| base.to_owned())
}

fn custom_address(page: &Rc<Page>) {
    let Some(controller) = page.controller.load() else {
        return;
    };
    let mtm = controller.mtm();
    let dialog = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(&tr("Custom Address"))),
        Some(&NSString::from_str(&tr(
            "An OpenAI-compatible API address that starts with https://.",
        ))),
        UIAlertControllerStyle::Alert,
        mtm,
    );
    let current = stored_settings(&page.pages.library).text_base;
    let configure = RcBlock::new(move |field: NonNull<UITextField>| {
        let field = unsafe { field.as_ref() };
        field.setText(current.as_deref().map(NSString::from_str).as_deref());
        field.setPlaceholder(Some(&NSString::from_str("https://")));
        unsafe {
            set_text_input_trait(field, sel!(setKeyboardType:), UIKeyboardType::URL.0);
            set_text_input_trait(
                field,
                sel!(setAutocapitalizationType:),
                UITextAutocapitalizationType::None.0,
            );
            set_text_input_trait(
                field,
                sel!(setAutocorrectionType:),
                UITextAutocorrectionType::No.0,
            );
            set_text_input_trait(field, sel!(setReturnKeyType:), UIReturnKeyType::Done.0);
        }
    });
    dialog.addTextFieldWithConfigurationHandler(Some(&configure));
    dialog.addAction(&UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("Cancel"))),
        UIAlertActionStyle::Cancel,
        None,
        mtm,
    ));
    let fields = Weak::from(&*dialog);
    let page = page.clone();
    let save = RcBlock::new(move |_: NonNull<UIAlertAction>| {
        let Some(field) = fields
            .load()
            .and_then(|dialog| dialog.textFields()?.firstObject())
        else {
            return;
        };
        let Some(base) = dubbing::text_base(&field_text(&field)) else {
            with_controller(&page, |controller| {
                alert(
                    controller,
                    &tr("Invalid Address"),
                    &tr("Enter an address that starts with https://."),
                );
            });
            return;
        };
        page.pages.save(|settings| {
            if settings.text_base.as_deref() != Some(base.as_str()) {
                settings.text_base = Some(base);
                settings.text_model = None;
            }
        });
        changed(&page);
    });
    let save = UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("Save"))),
        UIAlertActionStyle::Default,
        Some(&save),
        mtm,
    );
    dialog.addAction(&save);
    dialog.setPreferredAction(Some(&save));
    crate::store::modal(&controller, &dialog, None);
}

fn fetch_models(page: &Rc<Page>, base: String, key: String) {
    page.listed.replace(Listed::Loading);
    redraw(page);
    let done = page.clone();
    page.pages.run(
        move || dubbing::models(&base, &key),
        move |result| {
            done.listed.replace(Listed::Models(result));
            redraw(&done);
        },
    );
}

fn draw_models(page: &Rc<Page>, content: &UIStackView) {
    let mtm = content.mtm();
    let selected = stored_settings(&page.pages.library).text_model;
    let rows: Vec<Retained<UIView>> = match &*page.listed.borrow() {
        Listed::Models(Ok(models)) if models.is_empty() => {
            vec![value_row(&tr("This service lists no models."), "", mtm)]
        }
        Listed::Models(Ok(models)) => models
            .iter()
            .map(|model| {
                let page = page.clone();
                let chosen = model.clone();
                choice_row(
                    model,
                    None,
                    selected.as_deref() == Some(model.as_str()),
                    mtm,
                    move || {
                        let chosen = chosen.clone();
                        page.pages
                            .save(|settings| settings.text_model = Some(chosen));
                        if let Some(parent) = &page.parent {
                            changed(parent);
                        }
                        if let Some(nav) = page
                            .controller
                            .load()
                            .and_then(|controller| controller.navigationController())
                        {
                            nav.popViewControllerAnimated(true);
                        }
                    },
                )
            })
            .collect(),
        Listed::Models(Err(failure)) => retry_rows(page, failure, mtm),
        Listed::Loading | Listed::Voices(_) => vec![value_row(&tr("Loading…"), "", mtm)],
    };
    content.addArrangedSubview(&section("", &rows, mtm));
}

fn retry_rows(page: &Rc<Page>, failure: &Failure, mtm: MainThreadMarker) -> Vec<Retained<UIView>> {
    let message = label(
        &failure_text(failure),
        17.0,
        unsafe { UIFontWeightRegular },
        &ink(),
        mtm,
    );
    message.setNumberOfLines(0);
    let page = page.clone();
    let retry = action_row(&tr("Try Again"), Tone::Plain, mtm, move || {
        let settings = stored_settings(&page.pages.library);
        if matches!(&*page.listed.borrow(), Listed::Voices(_)) {
            if let Some(key) = voice_key() {
                fetch_voices(&page, key);
            }
        } else if let Some(base) = settings.text_base
            && let Some(key) = text_key(&base)
        {
            fetch_models(&page, base, key);
        }
    });
    vec![
        padded(&message, insets(16.0, 18.0, 16.0, 18.0)).into_super(),
        retry,
    ]
}

fn draw_voice(page: &Rc<Page>, content: &UIStackView) {
    let mtm = content.mtm();
    let settings = stored_settings(&page.pages.library);
    let saved = voice_key().is_some();
    let key_page = page.clone();
    let key = nav_row(
        "key",
        &tr("API Key"),
        &tr(if saved { "Saved" } else { "Not Set" }),
        mtm,
        move || {
            let target = key_page.clone();
            with_controller(&key_page, |controller| {
                key_prompt(controller, "ElevenLabs API Key", saved, move |key| {
                    let result = match &key {
                        Some(key) => write_secret(VOICE_SERVICE, VOICE_ACCOUNT, key.as_bytes()),
                        None => remove_secret(VOICE_SERVICE, VOICE_ACCOUNT),
                    };
                    if result.is_err()
                        && let Some(controller) = target.controller.load()
                    {
                        alert(
                            &controller,
                            &tr("Couldn’t Save"),
                            &tr("The API key couldn’t be saved in Keychain."),
                        );
                    }
                    changed(&target);
                });
            });
        },
    );
    content.addArrangedSubview(&section("ElevenLabs", &[key], mtm));

    let group = section(&tr("Model"), &[], mtm);
    // section 总会放一张卡片底；模型卡片自己就是卡片，换成横着滑的一排。
    if let Some(card) = group.arrangedSubviews().lastObject() {
        group.removeArrangedSubview(&card);
        card.removeFromSuperview();
    }
    group.addArrangedSubview(&model_cards(page, &settings.voice_model, mtm));
    group.addArrangedSubview(&note(
        &tr("Eleven v3 performs the audio tags in the script. The other models read the passage as written."),
        mtm,
    ));
    content.addArrangedSubview(&group);

    let voice_page = page.clone();
    let voice = nav_row(
        "person.wave.2",
        &tr("Voice"),
        &settings.voice_name.unwrap_or_else(|| tr("Not Set")),
        mtm,
        move || {
            let page = voice_page.clone();
            let Some(key) = voice_key() else {
                with_controller(&page, |controller| {
                    alert(
                        controller,
                        &tr("Add an API Key"),
                        &tr("Add your ElevenLabs API key to see your voices."),
                    );
                });
                return;
            };
            let Some(controller) = page.controller.load() else {
                return;
            };
            let list = open_page(
                &controller,
                &tr("Voice"),
                page.pages.clone(),
                Some(page.clone()),
                draw_voices,
            );
            fetch_voices(&list, key);
        },
    );
    content.addArrangedSubview(&section(&tr("Voice"), &[voice], mtm));
}

/// 模型卡片照 ElevenLabs 应用：一排横着滑，左上角版本号，下面名称、一句话和标签；选中的描一圈并打勾。
fn model_cards(page: &Rc<Page>, current: &str, mtm: MainThreadMarker) -> Retained<UIView> {
    const WIDTH: f64 = 160.0;
    const HEIGHT: f64 = 172.0;
    let scroll = UIScrollView::new(mtm);
    scroll.setShowsHorizontalScrollIndicator(false);
    scroll.setAlwaysBounceHorizontal(true);
    let row = horizontal(10.0, mtm);
    row.setAlignment(UIStackViewAlignment::Fill);
    row.setDirectionalLayoutMargins(insets(0.0, 18.0, 0.0, 18.0));
    row.setLayoutMarginsRelativeArrangement(true);
    row.setTranslatesAutoresizingMaskIntoConstraints(false);
    scroll.addSubview(&row);
    let guide = scroll.contentLayoutGuide();
    activate(
        &[
            row.topAnchor().constraintEqualToAnchor(&guide.topAnchor()),
            row.bottomAnchor()
                .constraintEqualToAnchor(&guide.bottomAnchor()),
            row.leadingAnchor()
                .constraintEqualToAnchor(&guide.leadingAnchor()),
            row.trailingAnchor()
                .constraintEqualToAnchor(&guide.trailingAnchor()),
            row.heightAnchor()
                .constraintEqualToAnchor(&scroll.frameLayoutGuide().heightAnchor()),
            scroll.heightAnchor().constraintEqualToConstant(HEIGHT),
        ],
        mtm,
    );
    for (model, name, version, line, tag) in VOICE_MODELS {
        let on = model == current;
        let card = UIButton::new(mtm);
        card.setAccessibilityLabel(Some(&NSString::from_str(name)), mtm);
        card.setBackgroundColor(Some(&card_color()));
        card.layer().setCornerRadius(20.0);
        card.layer()
            .setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
        if on {
            card.setSelected(true);
            card.layer().setBorderWidth(2.0);
            // SAFETY: 只取一个 CGColor；深浅切换时整页会重画。
            let edge = unsafe { UIColor::labelColor().CGColor() };
            card.layer().setBorderColor(Some(&edge));
        }
        activate(
            &[
                card.widthAnchor().constraintEqualToConstant(WIDTH),
                card.heightAnchor().constraintEqualToConstant(HEIGHT),
            ],
            mtm,
        );
        let chip_view = chip(version, mtm);
        let mut frame = chip_view.frame();
        frame.origin = CGPoint::new(14.0, 14.0);
        chip_view.setFrame(frame);
        card.addSubview(&chip_view);
        if on {
            let check = UIImageView::initWithImage(
                UIImageView::alloc(mtm),
                symbol("checkmark.circle.fill", 20.0).as_deref(),
            );
            unsafe { check.setTintColor(Some(&UIColor::labelColor())) };
            check.setFrame(CGRect::new(
                CGPoint::new(WIDTH - 36.0, 12.0),
                CGSize::new(24.0, 24.0),
            ));
            card.addSubview(&check);
        }
        let title = label(
            name,
            16.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::labelColor(),
            mtm,
        );
        title.setNumberOfLines(2);
        let width = WIDTH - 28.0;
        let title_height = title
            .sizeThatFits(CGSize::new(width, f64::MAX))
            .height
            .ceil();
        title.setFrame(CGRect::new(
            CGPoint::new(14.0, 50.0),
            CGSize::new(width, title_height),
        ));
        card.addSubview(&title);
        let detail = label(
            &tr(line),
            13.0,
            unsafe { UIFontWeightRegular },
            &caption(),
            mtm,
        );
        detail.setNumberOfLines(3);
        detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let detail_height = detail
            .sizeThatFits(CGSize::new(width, f64::MAX))
            .height
            .ceil()
            .min(HEIGHT - 52.0 - title_height - 46.0);
        detail.setFrame(CGRect::new(
            CGPoint::new(14.0, 54.0 + title_height),
            CGSize::new(width, detail_height),
        ));
        card.addSubview(&detail);
        let tag_view = chip(&tr(tag), mtm);
        let mut frame = tag_view.frame();
        frame.origin = CGPoint::new(14.0, HEIGHT - 14.0 - frame.size.height);
        tag_view.setFrame(frame);
        card.addSubview(&tag_view);
        for view in card.subviews().iter() {
            view.setUserInteractionEnabled(false);
        }
        let page = page.clone();
        card.addAction_forControlEvents(
            &action(
                move || {
                    if !on {
                        page.pages
                            .save(|settings| settings.voice_model = model.to_owned());
                        changed(&page);
                    }
                },
                mtm,
            ),
            UIControlEvents::TouchUpInside,
        );
        row.addArrangedSubview(&card);
    }
    scroll.into_super()
}

fn chip(text: &str, mtm: MainThreadMarker) -> Retained<UIView> {
    let text = label(text, 12.0, unsafe { UIFontWeightMedium }, &caption(), mtm);
    let size = text.sizeThatFits(CGSize::new(f64::MAX, 24.0));
    let width = size.width.ceil() + 18.0;
    let chip = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(CGPoint::ZERO, CGSize::new(width, 24.0)),
    );
    chip.setBackgroundColor(Some(&appearance_color(
        UIColor::colorWithWhite_alpha(0.0, 0.06),
        UIColor::colorWithWhite_alpha(1.0, 0.1),
    )));
    chip.layer().setCornerRadius(12.0);
    text.setTextAlignment(NSTextAlignment::Center);
    text.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(width, 24.0)));
    chip.addSubview(&text);
    chip
}

fn card_color() -> Retained<UIColor> {
    appearance_color(
        UIColor::colorWithWhite_alpha(0.0, 0.03),
        crate::store::rgb(0x1C1C1E),
    )
}

fn fetch_voices(page: &Rc<Page>, key: String) {
    page.listed.replace(Listed::Loading);
    redraw(page);
    let done = page.clone();
    page.pages.run(
        move || dubbing::voices(&key),
        move |result| {
            done.listed.replace(Listed::Voices(result));
            redraw(&done);
        },
    );
}

fn draw_voices(page: &Rc<Page>, content: &UIStackView) {
    let mtm = content.mtm();
    let selected = stored_settings(&page.pages.library).voice_id;
    let previewing = PREVIEW.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|preview| unsafe { preview.audio.isPlaying() })
            .map(|preview| preview.id.clone())
    });
    let rows: Vec<Retained<UIView>> = match &*page.listed.borrow() {
        Listed::Voices(Ok(voices)) if voices.is_empty() => {
            vec![value_row(
                &tr("No voices in this ElevenLabs account."),
                "",
                mtm,
            )]
        }
        Listed::Voices(Ok(voices)) => voices
            .iter()
            .map(|voice| {
                let row = horizontal(0.0, mtm);
                let choose_page = page.clone();
                let chosen = voice.clone();
                let choose = choice_row(
                    &voice.name,
                    voice.description.as_deref(),
                    selected.as_deref() == Some(voice.id.as_str()),
                    mtm,
                    move || {
                        let chosen = chosen.clone();
                        choose_page.pages.save(|settings| {
                            settings.voice_id = Some(chosen.id);
                            settings.voice_name = Some(chosen.name);
                        });
                        changed(&choose_page);
                    },
                );
                choose.setContentHuggingPriority_forAxis(1.0, UILayoutConstraintAxis::Horizontal);
                row.addArrangedSubview(&choose);
                if let Some(url) = voice.preview_url.clone() {
                    let playing = previewing.as_deref() == Some(voice.id.as_str());
                    let id = voice.id.clone();
                    let preview_page = page.clone();
                    let listen = UIButton::new(mtm);
                    listen.setImage_forState(
                        symbol(
                            if playing {
                                "stop.circle"
                            } else {
                                "play.circle"
                            },
                            24.0,
                        )
                        .as_deref(),
                        objc2_ui_kit::UIControlState::Normal,
                    );
                    unsafe { listen.setTintColor(Some(&ink())) };
                    listen.setAccessibilityLabel(
                        Some(&NSString::from_str(&tr(if playing {
                            "Stop Preview"
                        } else {
                            "Preview"
                        }))),
                        mtm,
                    );
                    activate(
                        &[
                            listen.widthAnchor().constraintEqualToConstant(56.0),
                            listen.heightAnchor().constraintEqualToConstant(56.0),
                        ],
                        mtm,
                    );
                    listen.addAction_forControlEvents(
                        &action(
                            move || preview(&preview_page, id.clone(), url.clone(), playing),
                            mtm,
                        ),
                        UIControlEvents::TouchUpInside,
                    );
                    row.addArrangedSubview(&listen);
                }
                row.into_super()
            })
            .collect(),
        Listed::Voices(Err(failure)) => retry_rows(page, failure, mtm),
        Listed::Loading | Listed::Models(_) => vec![value_row(&tr("Loading…"), "", mtm)],
    };
    content.addArrangedSubview(&section("", &rows, mtm));
}

fn preview(page: &Rc<Page>, id: String, url: String, playing: bool) {
    stop_preview();
    if playing {
        redraw(page);
        return;
    }
    let done = page.clone();
    page.pages.run(
        move || dubbing::preview(&url),
        move |result| {
            let Ok(bytes) = result else {
                with_controller(&done, |controller| {
                    alert(
                        controller,
                        &tr("Couldn’t Play"),
                        &tr("The preview couldn’t be loaded."),
                    );
                });
                return;
            };
            if let Some(player) = prepare_audio(&bytes) {
                stop_preview();
                request_play(&player);
                PREVIEW.with(|slot| {
                    *slot.borrow_mut() = Some(Preview {
                        id,
                        audio: player,
                        page: Rc::downgrade(&done),
                    });
                });
            } else {
                redraw(&done);
            }
        },
    );
}

pub(crate) fn stop_preview() {
    if let Some(preview) = PREVIEW.with(|slot| slot.borrow_mut().take()) {
        unsafe { preview.audio.stop() };
        playback_changed();
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    struct AudioDelegate;

    unsafe impl NSObjectProtocol for AudioDelegate {}

    unsafe impl AVAudioPlayerDelegate for AudioDelegate {
        #[unsafe(method(audioPlayerDidFinishPlaying:successfully:))]
        fn finished(&self, _: &AVAudioPlayer, _: bool) {
            DispatchQueue::main().exec_async(audio_finished);
        }

        #[unsafe(method(audioPlayerDecodeErrorDidOccur:error:))]
        fn decode_error(&self, _: &AVAudioPlayer, _: Option<&NSError>) {
            DispatchQueue::main().exec_async(audio_finished);
        }
    }
);

fn audio_finished() {
    playback_changed();
    let page = PREVIEW.with(|slot| {
        let slot = slot.borrow();
        let preview = slot.as_ref()?;
        if unsafe { preview.audio.isPlaying() } {
            return None;
        }
        preview.page.upgrade()
    });
    if let Some(page) = page {
        redraw(&page);
    }
}

fn playback_changed() {
    crate::tabs::emit(crate::shell::ShellEvent::DubChanged);
}

fn request_play(audio: &Retained<AVAudioPlayer>) {
    crate::tabs::emit(crate::shell::ShellEvent::PlayDub(audio.clone()));
}

pub(crate) fn start_if_current(audio: &AVAudioPlayer, suspend_radio: impl FnOnce()) {
    let preview = PREVIEW.with(|slot| {
        let slot = slot.borrow();
        let preview = slot.as_ref()?;
        std::ptr::eq(&*preview.audio, audio).then(|| preview.page.clone())
    });
    let in_reader = with_player(|bar| {
        bar.audio
            .as_ref()
            .is_some_and(|player| std::ptr::eq(&**player, audio))
    })
    .unwrap_or(false);
    if preview.is_none() && !in_reader {
        return;
    }
    suspend_radio();
    let _ = unsafe { audio.play() };
    if in_reader {
        with_player(|bar| show_time(bar));
    }
    if let Some(page) = preview.and_then(|page| page.upgrade()) {
        redraw(&page);
    }
}

pub(crate) fn is_playing() -> bool {
    PREVIEW.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|preview| unsafe { preview.audio.isPlaying() })
    }) || with_player(|bar| {
        bar.audio
            .as_ref()
            .is_some_and(|audio| unsafe { audio.isPlaying() })
    })
    .unwrap_or(false)
}

/// 播放类别：静音开关打开时也有声音，配音是用户自己点的。
pub(crate) fn activate_audio_session() {
    unsafe {
        let session = AVAudioSession::sharedInstance();
        if let Some(category) = AVAudioSessionCategoryPlayback {
            let _ = session.setCategory_error(category);
        }
        let _ = session.setActive_error(true);
    }
}

fn prepare_audio(bytes: &[u8]) -> Option<Retained<AVAudioPlayer>> {
    activate_audio_session();
    unsafe {
        let data = NSData::with_bytes(bytes);
        let player = AVAudioPlayer::initWithData_error(AVAudioPlayer::alloc(), &data).ok()?;
        AUDIO_DELEGATE
            .with(|delegate| player.setDelegate(Some(ProtocolObject::from_ref(&**delegate))));
        player.prepareToPlay().then_some(player)
    }
}

/// 列表里可选的一行：名字、下面一行灰字，选中的右边打勾。
pub(crate) fn choice_row(
    title: &str,
    detail: Option<&str>,
    selected: bool,
    mtm: MainThreadMarker,
    handler: impl Fn() + 'static,
) -> Retained<UIView> {
    let row = horizontal(12.0, mtm);
    row.setDirectionalLayoutMargins(insets(10.0, 18.0, 10.0, 18.0));
    row.setLayoutMarginsRelativeArrangement(true);
    row.setUserInteractionEnabled(false);
    let text = vertical(2.0, mtm);
    let name = label(title, 17.0, unsafe { UIFontWeightRegular }, &ink(), mtm);
    name.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    text.addArrangedSubview(&name);
    if let Some(detail) = detail {
        let detail = label(
            detail,
            13.0,
            unsafe { UIFontWeightRegular },
            &caption(),
            mtm,
        );
        text.addArrangedSubview(&detail);
    }
    text.setContentHuggingPriority_forAxis(1.0, UILayoutConstraintAxis::Horizontal);
    row.addArrangedSubview(&text);
    let check = UIImageView::initWithImage(
        UIImageView::alloc(mtm),
        symbol("checkmark", 15.0).as_deref(),
    );
    unsafe { check.setTintColor(Some(&UIColor::labelColor())) };
    check.setContentMode(UIViewContentMode::Center);
    // 竖排的文字栈没有固有宽度，多出来的宽度会落到勾上，勾就跑到行中间去了。
    check.setContentHuggingPriority_forAxis(1000.0, UILayoutConstraintAxis::Horizontal);
    check.setHidden(!selected);
    row.addArrangedSubview(&check);

    let button = UIButton::new(mtm);
    button.setAccessibilityLabel(Some(&NSString::from_str(title)), mtm);
    button.setSelected(selected);
    button.addAction_forControlEvents(&action(handler, mtm), UIControlEvents::TouchUpInside);
    let pressed = Weak::from(&*button);
    button.addAction_forControlEvents(
        &action(
            move || {
                if let Some(button) = pressed.load() {
                    button.setBackgroundColor(Some(&appearance_color(
                        UIColor::colorWithWhite_alpha(0.0, 0.09),
                        UIColor::colorWithWhite_alpha(1.0, 0.1),
                    )));
                }
            },
            mtm,
        ),
        UIControlEvents::TouchDown | UIControlEvents::TouchDragEnter,
    );
    let released = Weak::from(&*button);
    button.addAction_forControlEvents(
        &action(
            move || {
                if let Some(button) = released.load() {
                    button.setBackgroundColor(None);
                }
            },
            mtm,
        ),
        UIControlEvents::TouchUpInside
            | UIControlEvents::TouchUpOutside
            | UIControlEvents::TouchCancel
            | UIControlEvents::TouchDragExit,
    );
    row.setTranslatesAutoresizingMaskIntoConstraints(false);
    button.addSubview(&row);
    activate(
        &[
            row.topAnchor().constraintEqualToAnchor(&button.topAnchor()),
            row.bottomAnchor()
                .constraintEqualToAnchor(&button.bottomAnchor()),
            row.leadingAnchor()
                .constraintEqualToAnchor(&button.leadingAnchor()),
            row.trailingAnchor()
                .constraintEqualToAnchor(&button.trailingAnchor()),
            button
                .heightAnchor()
                .constraintGreaterThanOrEqualToConstant(56.0),
        ],
        mtm,
    );
    button.into_super().into_super()
}

/// 分组卡片下面的一段灰字说明。
pub(crate) fn note(text: &str, mtm: MainThreadMarker) -> Retained<UIView> {
    let text = label(text, 13.0, unsafe { UIFontWeightRegular }, &caption(), mtm);
    text.setNumberOfLines(0);
    padded(&text, insets(0.0, 36.0, 0.0, 36.0)).into_super()
}

/// 安全输入框的 API Key 对话框。存过的 Key 不回填：框里只有新输入的。
fn key_prompt(
    owner: &UIViewController,
    title: &str,
    saved: bool,
    store: impl Fn(Option<String>) + 'static,
) {
    let mtm = owner.mtm();
    let message = if saved {
        tr("A key is saved in this iPhone’s Keychain. Enter a new one to replace it.")
    } else {
        tr("The key is kept only in this iPhone’s Keychain.")
    };
    let dialog = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(title)),
        Some(&NSString::from_str(&message)),
        UIAlertControllerStyle::Alert,
        mtm,
    );
    let configure = RcBlock::new(move |field: NonNull<UITextField>| {
        let field = unsafe { field.as_ref() };
        field.setPlaceholder(Some(&NSString::from_str(&tr("Paste API Key"))));
        unsafe {
            set_text_input_trait(field, sel!(setSecureTextEntry:), objc2::runtime::Bool::YES);
            set_text_input_trait(
                field,
                sel!(setAutocapitalizationType:),
                UITextAutocapitalizationType::None.0,
            );
            set_text_input_trait(
                field,
                sel!(setAutocorrectionType:),
                UITextAutocorrectionType::No.0,
            );
            set_text_input_trait(field, sel!(setReturnKeyType:), UIReturnKeyType::Done.0);
        }
    });
    dialog.addTextFieldWithConfigurationHandler(Some(&configure));
    dialog.addAction(&UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("Cancel"))),
        UIAlertActionStyle::Cancel,
        None,
        mtm,
    ));
    let store = Rc::new(store);
    if saved {
        let remove_store = store.clone();
        let remove = RcBlock::new(move |_: NonNull<UIAlertAction>| remove_store(None));
        dialog.addAction(&UIAlertAction::actionWithTitle_style_handler(
            Some(&NSString::from_str(&tr("Remove"))),
            UIAlertActionStyle::Destructive,
            Some(&remove),
            mtm,
        ));
    }
    let fields = Weak::from(&*dialog);
    let save = RcBlock::new(move |_: NonNull<UIAlertAction>| {
        let Some(field) = fields
            .load()
            .and_then(|dialog| dialog.textFields()?.firstObject())
        else {
            return;
        };
        let key = field_text(&field).trim().to_owned();
        if !key.is_empty() {
            store(Some(key));
        }
    });
    let save = UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("Save"))),
        UIAlertActionStyle::Default,
        Some(&save),
        mtm,
    );
    dialog.addAction(&save);
    dialog.setPreferredAction(Some(&save));
    crate::store::modal(owner, &dialog, None);
}

/// 播放条上要阅读界面来做的事：它们要动书库或正在跑的生成。
#[derive(Clone, Copy, Debug)]
pub(crate) enum Command {
    Close,
    /// 按这个方式重新生成：`true` 是情景配音。
    Regenerate(bool),
    Delete,
}

pub(crate) enum Stage {
    Script,
    Voice,
}

/// 阅读界面底部浮着的播放条：一颗玻璃胶囊（音色名、进度、播放/暂停、「…」）和旁边一个玻璃 ✕。
struct Player {
    bar: Retained<UIView>,
    title: Retained<UILabel>,
    status: Retained<UILabel>,
    toggle: Retained<UIButton>,
    more: Retained<UIButton>,
    spinner: Retained<UIActivityIndicatorView>,
    audio: Option<Retained<AVAudioPlayer>>,
}

thread_local! {
    static PLAYER: RefCell<Option<Player>> = const { RefCell::new(None) };
}

fn with_player<T>(then: impl FnOnce(&mut Player) -> T) -> Option<T> {
    PLAYER.with(|slot| slot.borrow_mut().as_mut().map(then))
}

fn ensure_player(mtm: MainThreadMarker) -> bool {
    if PLAYER.with(|slot| slot.borrow().is_some()) {
        return true;
    }
    let Some(overlay) = crate::native::overlay_view() else {
        return false;
    };
    const HEIGHT: f64 = 52.0;
    const GAP: f64 = 8.0;
    let bounds = overlay.bounds();
    let safe = overlay.safeAreaInsets();
    let width = (bounds.size.width - 32.0).min(400.0);
    let capsule_width = width - HEIGHT - GAP;
    let bar = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(
            CGPoint::new(
                (bounds.size.width - width) / 2.0,
                // 停在阅读界面底栏（进度条、页码、右下角的「…」）上面，界面栏显示时不压住它们。
                bounds.size.height - safe.bottom - HEIGHT - 76.0,
            ),
            CGSize::new(width, HEIGHT),
        ),
    );
    bar.setAutoresizingMask(
        UIViewAutoresizing::FlexibleLeftMargin
            | UIViewAutoresizing::FlexibleRightMargin
            | UIViewAutoresizing::FlexibleTopMargin,
    );
    let glass = UIVisualEffectView::initWithEffect(
        UIVisualEffectView::alloc(mtm),
        Some(&UIGlassEffect::effectWithStyle(
            UIGlassEffectStyle::Regular,
            mtm,
        )),
    );
    glass.setCornerConfiguration(&UICornerConfiguration::capsuleConfiguration());
    glass.setFrame(CGRect::new(
        CGPoint::ZERO,
        CGSize::new(capsule_width, HEIGHT),
    ));
    let content = glass.contentView();
    let text_width = capsule_width - 20.0 - 96.0;
    let title = label(
        "",
        15.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    title.setFrame(CGRect::new(
        CGPoint::new(20.0, 8.0),
        CGSize::new(text_width, 20.0),
    ));
    content.addSubview(&title);
    let status = UILabel::new(mtm);
    unsafe {
        status.setFont(Some(&UIFont::monospacedDigitSystemFontOfSize_weight(
            12.0,
            UIFontWeightRegular,
        )));
        status.setTextColor(Some(&UIColor::secondaryLabelColor()));
    }
    status.setFrame(CGRect::new(
        CGPoint::new(20.0, 28.0),
        CGSize::new(text_width, 16.0),
    ));
    content.addSubview(&status);

    let button = |name: &str, x: f64| {
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        config.setImage(symbol(name, 17.0).as_deref());
        config.setBaseForegroundColor(Some(&UIColor::labelColor()));
        let button = UIButton::buttonWithConfiguration_primaryAction(&config, None);
        button.setFrame(CGRect::new(
            CGPoint::new(x, (HEIGHT - 44.0) / 2.0),
            CGSize::new(44.0, 44.0),
        ));
        content.addSubview(&button);
        button
    };
    let toggle = button("pause.fill", capsule_width - 96.0);
    toggle.addAction_forControlEvents(
        &action(toggle_playback, mtm),
        UIControlEvents::TouchUpInside,
    );
    let more = button("ellipsis", capsule_width - 52.0);
    more.setAccessibilityLabel(Some(&NSString::from_str(&tr("More"))), mtm);
    more.setShowsMenuAsPrimaryAction(true);
    let spinner = UIActivityIndicatorView::initWithActivityIndicatorStyle(
        UIActivityIndicatorView::alloc(mtm),
        UIActivityIndicatorViewStyle::Medium,
    );
    spinner.setCenter(toggle.center());
    spinner.setHidesWhenStopped(true);
    content.addSubview(&spinner);
    bar.addSubview(&glass);

    let close = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("xmark", 15.0).as_deref(), mtm),
        Some(&action(
            || crate::native::emit(crate::native::Event::Dubbing(Command::Close)),
            mtm,
        )),
    );
    close.setAccessibilityLabel(Some(&NSString::from_str(&tr("Close"))), mtm);
    close.setFrame(CGRect::new(
        CGPoint::new(capsule_width + GAP, 0.0),
        CGSize::new(HEIGHT, HEIGHT),
    ));
    bar.addSubview(&close);
    overlay.addSubview(&bar);
    PLAYER.with(|slot| {
        *slot.borrow_mut() = Some(Player {
            bar,
            title,
            status,
            toggle,
            more,
            spinner,
            audio: None,
        })
    });
    true
}

/// 生成中：转圈，写着是在编写台本还是在生成语音；✕ 可以取消。
pub(crate) fn show_progress(voice_name: &str, scene: bool, stage: Stage) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    stop_preview();
    if !ensure_player(mtm) {
        return;
    }
    with_player(|player| {
        if let Some(audio) = player.audio.take() {
            unsafe { audio.stop() };
            playback_changed();
        }
        player
            .title
            .setText(Some(&NSString::from_str(&clip_title(voice_name, scene))));
        let status = match stage {
            Stage::Script => tr("Writing script…"),
            Stage::Voice => tr("Generating…"),
        };
        player.status.setText(Some(&NSString::from_str(&status)));
        player.toggle.setHidden(true);
        player.more.setHidden(true);
        player.spinner.startAnimating();
    });
}

/// 「…」里的几项跟着这段配音走：它是情景配音还是普通配音，就提供换成另一种。
fn clip_menu(scene: bool, mtm: MainThreadMarker) -> Retained<UIMenu> {
    let emit = |command| move || crate::native::emit(crate::native::Event::Dubbing(command));
    let regenerate = menu_item(
        &tr("Regenerate"),
        "arrow.clockwise",
        mtm,
        emit(Command::Regenerate(scene)),
    );
    let switch = menu_item(
        &tr(if scene {
            "Use Plain Dubbing"
        } else {
            "Use Scene Dubbing"
        }),
        if scene {
            "text.alignleft"
        } else {
            "theatermasks"
        },
        mtm,
        emit(Command::Regenerate(!scene)),
    );
    let delete = menu_item(&tr("Delete Dub"), "trash", mtm, emit(Command::Delete));
    delete.setAttributes(UIMenuElementAttributes::Destructive);
    let redo = UIMenu::menuWithTitle_image_identifier_options_children(
        &NSString::new(),
        None,
        None,
        UIMenuOptions::DisplayInline,
        &NSArray::from_retained_slice(&[regenerate.into_super(), switch.into_super()]),
        mtm,
    );
    UIMenu::menuWithChildren(
        &NSArray::from_retained_slice(&[redo.into_super(), delete.into_super()]),
        mtm,
    )
}

/// 胶囊上的标题：音色名和这段是哪种配音。
fn clip_title(voice_name: &str, scene: bool) -> String {
    format!("{voice_name} · {}", style_name(scene))
}

/// 放存好的配音。放不了时关掉播放条、说一声，返回假。
pub(crate) fn play(voice_name: &str, scene: bool, audio: &Path) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    stop_preview();
    let Some(player) = std::fs::read(audio)
        .ok()
        .and_then(|bytes| prepare_audio(&bytes))
    else {
        close();
        if let Some(root) = crate::native::root_controller() {
            alert(
                &root,
                &tr("Couldn’t Play"),
                &tr("The audio for this dub couldn’t be played."),
            );
        }
        return false;
    };
    if !ensure_player(mtm) {
        unsafe { player.stop() };
        return false;
    }
    request_play(&player);
    with_player(|bar| {
        if let Some(previous) = bar.audio.replace(player) {
            unsafe { previous.stop() };
        }
        bar.title
            .setText(Some(&NSString::from_str(&clip_title(voice_name, scene))));
        bar.more.setMenu(Some(&clip_menu(scene, mtm)));
        bar.spinner.stopAnimating();
        bar.toggle.setHidden(false);
        bar.more.setHidden(false);
        show_time(bar);
    });
    true
}

pub(crate) fn toggle_playback() {
    with_player(|player| {
        let Some(audio) = &player.audio else {
            return;
        };
        unsafe {
            if audio.isPlaying() {
                audio.pause();
                playback_changed();
            } else {
                stop_preview();
                request_play(audio);
            }
        }
        show_time(player);
    });
}

fn show_time(player: &Player) {
    let Some(audio) = &player.audio else {
        return;
    };
    let (playing, now, length) =
        unsafe { (audio.isPlaying(), audio.currentTime(), audio.duration()) };
    let clock = |seconds: f64| {
        let seconds = seconds.max(0.0).round() as u64;
        format!("{}:{:02}", seconds / 60, seconds % 60)
    };
    player.status.setText(Some(&NSString::from_str(&format!(
        "{} / {}",
        clock(now),
        clock(length)
    ))));
    if let Some(config) = player.toggle.configuration() {
        config.setImage(symbol(if playing { "pause.fill" } else { "play.fill" }, 17.0).as_deref());
        player.toggle.setConfiguration(Some(&config));
    }
    player.toggle.setAccessibilityLabel(
        Some(&NSString::from_str(&tr(if playing {
            "Pause"
        } else {
            "Play"
        }))),
        player.toggle.mtm(),
    );
}

pub(crate) enum Tick {
    Closed,
    /// 还在生成，或者还没开始放、已经放完。
    Idle,
    /// 放到第几秒；暂停时也是，那一句还亮着。
    At(f32),
}

/// 阅读界面每 0.1 秒问一次：更新进度，告诉它放到哪了。
pub(crate) fn tick() -> Tick {
    with_player(|player| {
        show_time(player);
        let Some(audio) = &player.audio else {
            return Tick::Idle;
        };
        let (playing, now, length) =
            unsafe { (audio.isPlaying(), audio.currentTime(), audio.duration()) };
        // 放完时 AVAudioPlayer 停在头上（或者末尾），这时不亮任何一句。
        if playing || (now > 0.0 && now < length - 0.05) {
            Tick::At(now as f32)
        } else {
            Tick::Idle
        }
    })
    .unwrap_or(Tick::Closed)
}

pub(crate) fn close() {
    let Some(player) = PLAYER.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    if let Some(audio) = &player.audio {
        unsafe { audio.stop() };
        playback_changed();
    }
    player.bar.removeFromSuperview();
}

/// 生成失败：关掉播放条，说明原因。`None` 是音频没能存到本机。
pub(crate) fn fail(failure: Option<&Failure>) {
    close();
    let Some(root) = crate::native::root_controller() else {
        return;
    };
    let message = match failure {
        Some(failure) => failure_text(failure),
        None => tr("The dub couldn’t be saved on this iPhone."),
    };
    alert(&root, &tr("Couldn’t Dub"), &message);
}

/// 还没填 ElevenLabs 的 Key 或没选音色：说清楚在哪设置，可以直接打开语音模型那一页。
pub(crate) fn needs_setup(pages: Pages) {
    let Some(root) = crate::native::root_controller() else {
        return;
    };
    let mtm = root.mtm();
    let dialog = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(&tr("Set Up Dubbing"))),
        Some(&NSString::from_str(&tr(
            "Add your ElevenLabs API key and choose a voice. You can also find this in Account › Dubbing.",
        ))),
        UIAlertControllerStyle::Alert,
        mtm,
    );
    dialog.addAction(&UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("Cancel"))),
        UIAlertActionStyle::Cancel,
        None,
        mtm,
    ));
    let pages = Rc::new(pages);
    let presenter = Weak::from(&*root);
    let set_up = RcBlock::new(move |_: NonNull<UIAlertAction>| {
        if let Some(presenter) = presenter.load() {
            present_voice_settings(&presenter, pages.clone());
        }
    });
    let set_up = UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("Set Up"))),
        UIAlertActionStyle::Default,
        Some(&set_up),
        mtm,
    );
    dialog.addAction(&set_up);
    dialog.setPreferredAction(Some(&set_up));
    crate::store::modal(&root, &dialog, None);
}

/// 要改用情景配音，但文本模型或会演语气标签的语音模型还没设置好。
pub(crate) fn needs_text_model() {
    if let Some(root) = crate::native::root_controller() {
        alert(
            &root,
            &tr("Set Up Scene Dubbing"),
            &tr(
                "Scene dubbing needs a text model and Eleven v3 or v4. You can set them up in Account › Dubbing.",
            ),
        );
    }
}

/// 从阅读界面直接打开语音模型那一页：一张自己带 ✕ 的面板。
pub(crate) fn open_voice_settings(pages: Pages) {
    if let Some(root) = crate::native::root_controller() {
        present_voice_settings(&root, Rc::new(pages));
    }
}

fn present_voice_settings(presenter: &UIViewController, pages: Rc<Pages>) {
    let mtm = presenter.mtm();
    let controller = UIViewController::new(mtm);
    let (_, content) = page(
        &controller,
        &tr("Voice Model"),
        30.0,
        insets(14.0, 0.0, 40.0, 0.0),
    );
    if let Some(view) = controller.view() {
        view.setBackgroundColor(Some(&page_color()));
    }
    controller
        .navigationItem()
        .setRightBarButtonItem(Some(&close_item(&controller)));
    let nav = navigation(&controller, false);
    nav.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
    let settings = Rc::new(Page {
        pages,
        controller: Weak::from(&*controller),
        content: Weak::from(&*content),
        parent: None,
        draw: draw_voice,
        listed: RefCell::new(Listed::Loading),
    });
    redraw(&settings);
    crate::store::modal(presenter, &nav, None);
}
