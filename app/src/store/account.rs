use std::cell::RefCell;
use std::path::Path;
use std::ptr::{NonNull, null, null_mut};

use block2::RcBlock;
use lectio_core::library::Library;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableDictionary, CFRetained, CFString, CFType,
};
use objc2_foundation::{NSNumber, NSRange};
use objc2_security::{
    SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate, errSecDuplicateItem,
    errSecItemNotFound, errSecSuccess, kSecAttrAccessible,
    kSecAttrAccessibleWhenUnlockedThisDeviceOnly, kSecAttrAccount, kSecAttrService, kSecClass,
    kSecClassGenericPassword, kSecReturnData, kSecValueData,
};
use objc2_ui_kit::{
    NSKernAttributeName, UIAction, UIAlertAction, UIAlertActionStyle, UIAlertController,
    UIAlertControllerStyle, UIButtonType, UIControlState, UIFontWeightBlack,
    UIGraphicsImageRenderer, UIGraphicsImageRendererContext, UIGraphicsImageRendererFormat,
    UIImagePickerController, UIImagePickerControllerDelegate, UIImagePickerControllerInfoKey,
    UIImagePickerControllerOriginalImage, UIImagePickerControllerSourceType, UIKeyboardType,
    UIMenu, UIMenuElement, UIMenuElementAttributes, UIModalPresentationStyle,
    UINavigationControllerDelegate, UIReturnKeyType, UIScrollViewDelegate,
    UITextAutocapitalizationType, UITextBorderStyle, UITextContentTypePassword,
    UITextContentTypeUsername, UITextField, UITextFieldViewMode,
};

use super::*;
use crate::appearance::{Interface, RadioMotion, RadioStyle};
use crate::localization::Language;
use crate::native::{field_text, set_text_input_trait};

const SESSION_SERVICE: &str = "com.gokwok.lectio.store.session";

fn item_query(service: &str, account: &str) -> CFRetained<CFMutableDictionary<CFString, CFType>> {
    let service = CFString::from_str(service);
    let account = CFString::from_str(account);
    let query = CFMutableDictionary::<CFString, CFType>::with_capacity(5);
    unsafe {
        query.set(kSecClass, kSecClassGenericPassword);
        query.set(kSecAttrService, &service);
        query.set(kSecAttrAccount, &account);
    }
    query
}

pub(crate) fn read_secret(service: &str, account: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let query = item_query(service, account);
    query.set(unsafe { kSecReturnData }, CFBoolean::new(true));
    let mut result = null();
    let status = unsafe { SecItemCopyMatching(query.as_opaque(), &mut result) };
    if status == errSecItemNotFound {
        return Ok(None);
    }
    anyhow::ensure!(status == errSecSuccess, "Keychain read failed ({status})");
    let data =
        unsafe { CFRetained::from_raw(NonNull::new(result.cast_mut()).expect("Keychain result")) };
    let data = data
        .downcast::<CFData>()
        .map_err(|_| anyhow::anyhow!("Invalid Keychain item"))?;
    Ok(Some(unsafe { data.as_bytes_unchecked() }.to_vec()))
}

pub(crate) fn write_secret(service: &str, account: &str, secret: &[u8]) -> anyhow::Result<()> {
    let data = CFData::from_bytes(secret);
    let query = item_query(service, account);
    let add = item_query(service, account);
    unsafe {
        add.set(kSecValueData, &data);
        add.set(
            kSecAttrAccessible,
            kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
        );
    }
    let mut status = unsafe { SecItemAdd(add.as_opaque(), null_mut()) };
    if status == errSecDuplicateItem {
        let changes =
            unsafe { CFDictionary::<CFString, CFType>::from_slices(&[kSecValueData], &[&data]) };
        status = unsafe { SecItemUpdate(query.as_opaque(), changes.as_opaque()) };
    }
    anyhow::ensure!(status == errSecSuccess, "Keychain write failed ({status})");
    Ok(())
}

pub(crate) fn remove_secret(service: &str, account: &str) -> anyhow::Result<()> {
    let query = item_query(service, account);
    let status = unsafe { SecItemDelete(query.as_opaque()) };
    anyhow::ensure!(
        status == errSecSuccess || status == errSecItemNotFound,
        "Keychain delete failed ({status})"
    );
    Ok(())
}

/// 钥匙串里存的是 `[user_id, user_key]`，后来登录的还多一个登录邮箱：接口不一定给邮箱。
fn read_item(domain: &str) -> anyhow::Result<Option<Vec<String>>> {
    let Some(data) = read_secret(SESSION_SERVICE, domain)? else {
        return Ok(None);
    };
    Ok(Some(serde_json::from_slice(&data)?))
}

pub(super) fn read_session(domain: &str) -> anyhow::Result<Option<Session>> {
    let Some(fields) = read_item(domain)? else {
        return Ok(None);
    };
    let [user_id, user_key, ..] = fields.as_slice() else {
        anyhow::bail!("Invalid Keychain item");
    };
    Ok(Some(Session {
        user_id: user_id.clone(),
        user_key: user_key.clone(),
    }))
}

fn read_sign_in_email(domain: &str) -> Option<String> {
    read_item(domain).ok()??.into_iter().nth(2)
}

fn write_session(domain: &str, session: &Session, email: &str) -> anyhow::Result<()> {
    let data = serde_json::to_vec(&(&session.user_id, &session.user_key, email))?;
    write_secret(SESSION_SERVICE, domain, &data)
}

/// 账户页。资料（名字、头像）存在本机书库里，和书店账号分开：不登录书店也有自己的名字。
/// 书店资料每换一次会话才向接口要一次，改名、换头像只重画。
struct AccountPage {
    store: Rc<Store>,
    content: RefCell<Option<Weak<UIStackView>>>,
    fetched_for: RefCell<Option<Session>>,
    account: RefCell<Option<Result<store::Account, ()>>>,
}

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioAccountController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = AccountPage]
    struct AccountController;

    unsafe impl NSObjectProtocol for AccountController {}

    unsafe impl UINavigationControllerDelegate for AccountController {}

    unsafe impl UIImagePickerControllerDelegate for AccountController {
        #[unsafe(method(imagePickerController:didFinishPickingMediaWithInfo:))]
        unsafe fn picked(
            &self,
            picker: &UIImagePickerController,
            info: &NSDictionary<UIImagePickerControllerInfoKey, AnyObject>,
        ) {
            let image = unsafe { info.objectForKey(UIImagePickerControllerOriginalImage) }
                .and_then(|image| image.downcast::<UIImage>().ok());
            let Some(image) = image else {
                picker.dismissViewControllerAnimated_completion(true, None);
                return;
            };
            // 相册关好了再弹裁切页：两个一起动会被 UIKit 拒掉。
            let page = Weak::from(self);
            let open = RcBlock::new(move || {
                if let Some(page) = page.load() {
                    present_crop(&page, &image);
                }
            });
            picker.dismissViewControllerAnimated_completion(true, Some(&open));
        }

        #[unsafe(method(imagePickerControllerDidCancel:))]
        fn cancelled(&self, picker: &UIImagePickerController) {
            picker.dismissViewControllerAnimated_completion(true, None);
        }
    }
);

impl Store {
    pub(crate) fn present_account(self: &Rc<Self>, presenter: &UIViewController) {
        let mtm = presenter.mtm();
        let account = AccountController::alloc(mtm).set_ivars(AccountPage {
            store: self.clone(),
            content: RefCell::new(None),
            fetched_for: RefCell::new(None),
            account: RefCell::new(None),
        });
        let account: Retained<AccountController> = unsafe { msg_send![super(account), init] };
        let (_, content) = page(&account, &tr("Account"), 30.0, insets(14.0, 0.0, 0.0, 0.0));
        account
            .view()
            .expect("Account view")
            .setBackgroundColor(Some(&page_color()));
        account
            .navigationItem()
            .setRightBarButtonItem(Some(&close_item(&account)));
        *account.ivars().content.borrow_mut() = Some(Weak::from(&*content));
        let nav = navigation(&account, false);
        nav.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
        render(&account);
        let weak = Weak::from(&*account);
        self.observe_account(&account, move || {
            if let Some(account) = weak.load() {
                render(&account);
            }
        });
        modal(presenter, &nav, None);
    }

    /// 首页右上角的账户按钮：设了头像就用圆形的头像，原色显示；没设返回 None，用系统的人形。
    pub(crate) fn account_image(&self) -> Option<Retained<UIImage>> {
        const SIZE: f64 = 32.0;
        let path = Library::open(&self.library)
            .and_then(|library| library.profile())
            .ok()?
            .avatar?;
        let photo = UIImage::imageWithContentsOfFile(&NSString::from_str(&path.to_string_lossy()))?;
        let renderer = UIGraphicsImageRenderer::initWithSize(
            UIGraphicsImageRenderer::alloc(),
            CGSize::new(SIZE, SIZE),
        );
        let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
            let bounds = CGRect::new(CGPoint::ZERO, CGSize::new(SIZE, SIZE));
            objc2_ui_kit::UIBezierPath::bezierPathWithOvalInRect(bounds).addClip();
            photo.drawInRect(bounds);
        });
        // SAFETY: 绘制块只在这次调用里同步执行。
        let image = unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) };
        Some(image.imageWithRenderingMode(objc2_ui_kit::UIImageRenderingMode::AlwaysOriginal))
    }

    pub(super) fn present_sign_in(
        self: &Rc<Self>,
        presenter: &UIViewController,
        after_sign_in: Option<Rc<dyn Fn()>>,
    ) {
        let mtm = presenter.mtm();
        let controller = UIViewController::new(mtm);
        let (_, stack) = page(
            &controller,
            &tr("Sign In"),
            15.0,
            insets(20.0, 32.0, 22.0, 32.0),
        );
        controller
            .navigationItem()
            .setRightBarButtonItem(Some(&close_item(&controller)));
        let nav = navigation(&controller, false);
        nav.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
        stack.addArrangedSubview(&heading(&tr("Sign in to Z-Library"), 27.0, mtm));
        stack.addArrangedSubview(&secondary(
            &tr("Use your Z-Library account to get books and see your daily download quota."),
            16.0,
            mtm,
        ));

        let email = UITextField::new(mtm);
        email.setBorderStyle(UITextBorderStyle::RoundedRect);
        email.setPlaceholder(Some(&NSString::from_str(&tr("Email"))));
        email.setAccessibilityLabel(Some(&NSString::from_str(&tr("Email"))), mtm);
        unsafe {
            set_text_input_trait(
                &email,
                sel!(setKeyboardType:),
                UIKeyboardType::EmailAddress.0,
            );
            set_text_input_trait(
                &email,
                sel!(setAutocapitalizationType:),
                UITextAutocapitalizationType::None.0,
            );
            set_text_input_trait(
                &email,
                sel!(setTextContentType:),
                UITextContentTypeUsername as *const NSString,
            );
            set_text_input_trait(&email, sel!(setReturnKeyType:), UIReturnKeyType::Next.0);
        }
        let password = UITextField::new(mtm);
        password.setBorderStyle(UITextBorderStyle::RoundedRect);
        password.setPlaceholder(Some(&NSString::from_str(&tr("Password"))));
        password.setAccessibilityLabel(Some(&NSString::from_str(&tr("Password"))), mtm);
        unsafe {
            set_text_input_trait(
                &password,
                sel!(setSecureTextEntry:),
                objc2::runtime::Bool::YES,
            );
            set_text_input_trait(
                &password,
                sel!(setTextContentType:),
                UITextContentTypePassword as *const NSString,
            );
            set_text_input_trait(&password, sel!(setReturnKeyType:), UIReturnKeyType::Go.0);
        }
        for field in [&email, &password] {
            field
                .heightAnchor()
                .constraintEqualToConstant(50.0)
                .setActive(true);
            stack.addArrangedSubview(field);
        }
        let status = secondary("", 15.0, mtm);
        status.setHidden(true);
        let submit = {
            let store = self.clone();
            let owner = Weak::from(&*controller);
            let passwords = Weak::from(&*password);
            let emails = Weak::from(&*email);
            let status_view = Weak::from(&*status);
            Rc::new(move || {
                let (Some(owner), Some(email), Some(password), Some(status)) = (
                    owner.load(),
                    emails.load(),
                    passwords.load(),
                    status_view.load(),
                ) else {
                    return;
                };
                let entered_email = field_text(&email).trim().to_owned();
                let entered_password = field_text(&password);
                status.setHidden(false);
                if entered_email.is_empty() || entered_password.is_empty() {
                    status.setText(Some(&NSString::from_str(&tr(
                        "Enter your email and password.",
                    ))));
                    return;
                }
                if store.signing_in.replace(true) {
                    return;
                }
                email.resignFirstResponder();
                password.resignFirstResponder();
                password.setText(None);
                status.setText(Some(&NSString::from_str(&tr("Signing in…"))));
                if let Some(nav) = owner.navigationController() {
                    nav.setModalInPresentation(true);
                }
                if let Some(item) = owner.navigationItem().rightBarButtonItem() {
                    item.setEnabled(false);
                }
                let pending_store = store.clone();
                let domain = store.domain.clone();
                let owner = Weak::from(&*owner);
                let status = Weak::from(&*status);
                let after_sign_in = after_sign_in.clone();
                store.run(move || {
                    let session = store::login(&domain, &entered_email, &entered_password)
                        .map_err(|_| "Couldn’t sign in. Check your credentials and connection, then try again.")?;
                    write_session(&domain, &session, &entered_email)
                        .map_err(|_| "Couldn’t save the session in Keychain. Please try again.")?;
                    Ok(session)
                }, move |result| {
                    pending_store.signing_in.set(false);
                    let error = match result {
                        Ok(session) => {
                            pending_store.update_session(Ok(Some(session)));
                            if let Some(owner) = owner.load() {
                                let completion = after_sign_in.map(|done| RcBlock::new(move || done()));
                                owner.dismissViewControllerAnimated_completion(true, completion.as_deref());
                            }
                            return;
                        }
                        Err(error) => error,
                    };
                    if let Some(owner) = owner.load() {
                        if let Some(nav) = owner.navigationController() {
                            nav.setModalInPresentation(false);
                        }
                        if let Some(item) = owner.navigationItem().rightBarButtonItem() {
                            item.setEnabled(true);
                        }
                    }
                    if let Some(status) = status.load() {
                        status.setText(Some(&NSString::from_str(&tr(error))));
                    }
                });
            })
        };
        let next = Weak::from(&*password);
        email.addAction_forControlEvents(
            &action(
                move || {
                    if let Some(password) = next.load() {
                        password.becomeFirstResponder();
                    }
                },
                mtm,
            ),
            UIControlEvents::EditingDidEndOnExit,
        );
        let submit_on_keyboard = submit.clone();
        password.addAction_forControlEvents(
            &action(move || submit_on_keyboard(), mtm),
            UIControlEvents::EditingDidEndOnExit,
        );
        stack.addArrangedSubview(&button(&tr("Sign In"), true, move || submit(), mtm));
        stack.addArrangedSubview(&status);
        modal(presenter, &nav, None);
    }
}

fn render(page: &AccountController) {
    let state = page.ivars();
    let Some(content) = state.content.borrow().as_ref().and_then(Weak::load) else {
        return;
    };
    let store = &state.store;
    let mtm = page.mtm();
    // 换了界面语言后，标题也跟着重画。
    page.setTitle(Some(&NSString::from_str(&tr("Account"))));
    let session = store.session();
    let keychain_error = store.session.borrow().is_err();
    if *state.fetched_for.borrow() != session {
        state.fetched_for.replace(session.clone());
        let cached = store
            .account
            .borrow()
            .as_ref()
            .filter(|(owner, _)| Some(owner) == session.as_ref())
            .map(|(_, account)| Ok(account.clone()));
        state.account.replace(cached);
        if let Some(session) = session.clone() {
            let domain = store.domain.clone();
            let weak = Weak::from(page);
            store.run(
                move || store::profile(&domain, &session).map_err(|_| ()),
                move |result| {
                    let Some(page) = weak.load() else {
                        return;
                    };
                    // 老会话的钥匙串里没有邮箱：接口给了就补存，下次一打开就有，不用等接口。
                    let state = page.ivars();
                    if let (Ok(account), Some(session)) = (&result, state.store.session())
                        && let Some(email) = &account.email
                        && read_sign_in_email(&state.store.domain).as_ref() != Some(email)
                    {
                        let _ = write_session(&state.store.domain, &session, email);
                    }
                    // 页面整页重画会收起正开着的头像菜单，资料没变就不画。
                    if *state.account.borrow() == Some(result.clone()) {
                        return;
                    }
                    if let (Ok(account), Some(session)) = (&result, state.store.session()) {
                        state
                            .store
                            .account
                            .replace(Some((session, account.clone())));
                    }
                    state.account.replace(Some(result));
                    render(&page);
                },
            );
        }
    }
    let profile = Library::open(&store.library)
        .and_then(|library| library.profile())
        .unwrap_or_default();
    let fetched = state.account.borrow();
    let account = fetched.as_ref().and_then(|result| result.as_ref().ok());
    let email = account
        .and_then(|account| account.email.clone())
        .or_else(|| {
            session
                .as_ref()
                .and_then(|_| read_sign_in_email(&store.domain))
        });
    let name = profile
        .name
        .clone()
        .or_else(|| account.and_then(|account| account.name.clone()))
        .or_else(|| {
            let local = email.as_deref()?.split('@').next()?;
            (!local.is_empty()).then(|| local.to_owned())
        })
        .unwrap_or_else(|| tr("Reader"));

    remove_content(&content);
    content.addArrangedSubview(&profile_header(
        page,
        &name,
        profile.avatar.as_deref(),
        email.as_deref(),
        session.is_some(),
    ));

    let status = if keychain_error {
        tr("Account unavailable")
    } else if session.is_some() {
        tr("Signed in")
    } else {
        tr("Not Signed In")
    };
    let mut rows = vec![value_row("Z-Library", &status, mtm)];
    if session.is_some() {
        let email = email.clone().unwrap_or_else(|| "—".to_owned());
        rows.push(value_row(&tr("Email"), &email, mtm));
    } else if keychain_error {
        let store = store.clone();
        rows.push(action_row(&tr("Try Again"), Tone::Plain, mtm, move || {
            store.update_session(read_session(&store.domain));
        }));
    } else {
        let store = store.clone();
        let owner = Weak::from(page);
        rows.push(action_row(
            &tr("Sign In to Z-Library"),
            Tone::Plain,
            mtm,
            move || {
                if let Some(owner) = owner.load() {
                    store.present_sign_in(&owner, None);
                }
            },
        ));
    }
    content.addArrangedSubview(&section(&tr("Store Account"), &rows, mtm));

    let mut signed_in_footer = None;
    if session.is_some() {
        let quota = match fetched.as_ref() {
            None => value_row(&tr("Checking download quota…"), "", mtm),
            Some(Err(())) => value_row(&tr("Couldn’t check the download quota."), "", mtm),
            Some(Ok(account)) => quota_row(&account.quota, mtm),
        };
        content.addArrangedSubview(&section(&tr("Today’s Downloads"), &[quota], mtm));

        let store = store.clone();
        let owner = Weak::from(page);
        let sign_out = action_row(&tr("Sign Out"), Tone::Danger, mtm, move || {
            if remove_secret(SESSION_SERVICE, &store.domain).is_ok() {
                store.update_session(Ok(None));
            } else if let Some(owner) = owner.load() {
                alert(
                    &owner,
                    &tr("Couldn’t Sign Out"),
                    &tr("The session couldn’t be removed from Keychain."),
                );
            }
        });
        signed_in_footer = Some(sign_out);
    }

    let owner = Weak::from(page);
    let appearance = nav_row(
        "circle.lefthalf.filled",
        &tr("Appearance"),
        &tr(Interface::stored().name()),
        mtm,
        move || {
            if let Some(owner) = owner.load() {
                appearance_page(&owner);
            }
        },
    );
    let owner = Weak::from(page);
    let language = nav_row(
        "globe",
        &tr("Language"),
        &Language::stored().name(),
        mtm,
        move || {
            let Some(account) = owner.load() else {
                return;
            };
            let owner = owner.clone();
            language_page(&account, move || {
                if let Some(account) = owner.load() {
                    render(&account);
                }
            });
        },
    );
    content.addArrangedSubview(&section(&tr("General"), &[appearance, language], mtm));
    let owner = Weak::from(page);
    let pages = Rc::new(crate::dubbing::Pages {
        library: store.library.clone(),
        background: store.background.clone(),
        foreground: store.foreground.clone(),
        changed: Rc::new(move || {
            if let Some(owner) = owner.load() {
                render(&owner);
            }
        }),
    });
    for section in crate::dubbing::account_sections(page, pages) {
        content.addArrangedSubview(&section);
    }
    if let Some(sign_out) = signed_in_footer {
        content.addArrangedSubview(&section("", &[sign_out], mtm));
    }
    content.addArrangedSubview(&footer(mtm));
}

/// 语言页：跟随系统或单选一种，选了 Lectio 自己的字马上换；改的就是 iOS 设置里本 App 的「语言」。
fn language_page(owner: &UIViewController, changed: impl Fn() + 'static) {
    let (controller, content) = subpage(owner, &tr("Language"));
    let mtm = controller.mtm();
    let changed = Rc::new(changed);
    let render = Rc::new(RefCell::new(None::<Box<dyn Fn()>>));
    let weak_content = Weak::from(&*content);
    let weak_controller = Weak::from(&*controller);
    let again = render.clone();
    *render.borrow_mut() = Some(Box::new(move || {
        let Some(content) = weak_content.load() else {
            return;
        };
        remove_content(&content);
        if let Some(controller) = weak_controller.load() {
            controller
                .navigationItem()
                .setTitle(Some(&NSString::from_str(&tr("Language"))));
        }
        let current = Language::stored();
        let rows: Vec<Retained<UIView>> = Language::ALL
            .into_iter()
            .map(|choice| {
                // 单选了一种语言时读不到设备语言（读到的是选的那种），这时不写跟到了哪种。
                let detail = (choice == Language::System && current == Language::System)
                    .then(Language::current_name);
                let again = again.clone();
                let changed = changed.clone();
                crate::dubbing::choice_row(
                    &choice.name(),
                    detail.as_deref(),
                    choice == current,
                    mtm,
                    move || {
                        if choice == Language::stored() {
                            return;
                        }
                        choice.save();
                        if let Some(render) = again.borrow().as_ref() {
                            render();
                        }
                        changed();
                    },
                )
            })
            .collect();
        let group = section(&tr("App Language"), &rows, mtm);
        group.addArrangedSubview(&crate::dubbing::note(
            &tr("Lectio’s own pages switch right away. Photos, the keyboard and other system screens switch the next time you open Lectio."),
            mtm,
        ));
        content.addArrangedSubview(&group);
    }));
    if let Some(render) = render.borrow().as_ref() {
        render();
    }
}

/// 二级设置页：和账户页同样的底色，推进账户页的导航栈，左上角是系统的返回。
pub(crate) fn subpage(
    owner: &UIViewController,
    title: &str,
) -> (Retained<UIViewController>, Retained<UIStackView>) {
    let mtm = owner.mtm();
    let controller = UIViewController::new(mtm);
    let (_, content) = page(&controller, title, 30.0, insets(14.0, 0.0, 40.0, 0.0));
    controller
        .view()
        .expect("Settings page view")
        .setBackgroundColor(Some(&page_color()));
    if let Some(nav) = owner.navigationController() {
        nav.pushViewController_animated(&controller, true);
    }
    (controller, content)
}

pub(crate) fn page_color() -> Retained<UIColor> {
    appearance_color(rgb(0xF9F8F7), UIColor::blackColor())
}

/// 跳到下一级的行：左边 20pt 线条图标，右边当前值和 ›，按下时整行压暗。
pub(crate) fn nav_row(
    icon: &str,
    title: &str,
    value: &str,
    mtm: MainThreadMarker,
    handler: impl Fn() + 'static,
) -> Retained<UIView> {
    let row = horizontal(16.0, mtm);
    row.setDirectionalLayoutMargins(insets(12.0, 18.0, 12.0, 18.0));
    row.setLayoutMarginsRelativeArrangement(true);
    row.setUserInteractionEnabled(false);
    let glyph = UIImageView::initWithImage(UIImageView::alloc(mtm), symbol(icon, 18.0).as_deref());
    unsafe {
        glyph.setTintColor(Some(&appearance_color(
            rgb(0x8C8C8C),
            UIColor::colorWithWhite_alpha(1.0, 0.5),
        )))
    };
    glyph.setContentMode(UIViewContentMode::Center);
    activate(&[glyph.widthAnchor().constraintEqualToConstant(22.0)], mtm);
    row.addArrangedSubview(&glyph);
    row.addArrangedSubview(&label(
        title,
        17.0,
        unsafe { UIFontWeightRegular },
        &ink(),
        mtm,
    ));
    let value = label(value, 17.0, unsafe { UIFontWeightRegular }, &caption(), mtm);
    value.setTextAlignment(objc2_ui_kit::NSTextAlignment::Right);
    value.setContentHuggingPriority_forAxis(1.0, UILayoutConstraintAxis::Horizontal);
    row.addArrangedSubview(&value);
    let chevron = UIImageView::initWithImage(
        UIImageView::alloc(mtm),
        symbol("chevron.right", 13.0).as_deref(),
    );
    unsafe {
        chevron.setTintColor(Some(&appearance_color(
            rgb(0xB7B6B6),
            UIColor::colorWithWhite_alpha(1.0, 0.3),
        )))
    };
    row.addArrangedSubview(&chevron);

    let button = UIButton::new(mtm);
    button.setAccessibilityLabel(Some(&NSString::from_str(title)), mtm);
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
                    UIView::animateWithDuration_animations(
                        0.2,
                        &RcBlock::new({
                            let button = button.clone();
                            move || button.setBackgroundColor(None)
                        }),
                        mtm,
                    );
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

/// 外观：三台小手机，「跟随系统」画成半明半暗，选中的一台外面一圈 2pt 的环（照 quiet.md 外观页）。
fn appearance_page(owner: &UIViewController) {
    let (controller, content) = subpage(owner, &tr("Appearance"));
    let mtm = controller.mtm();
    let render = Rc::new(RefCell::new(None::<Box<dyn Fn()>>));
    let weak_content = Weak::from(&*content);
    let again = render.clone();
    *render.borrow_mut() = Some(Box::new(move || {
        let Some(content) = weak_content.load() else {
            return;
        };
        remove_content(&content);
        let current = Interface::stored();
        let choices = horizontal(0.0, mtm);
        choices.setDistribution(objc2_ui_kit::UIStackViewDistribution::EqualSpacing);
        choices.setAlignment(UIStackViewAlignment::Top);
        for choice in Interface::ALL {
            let again = again.clone();
            choices.addArrangedSubview(&phone_choice(choice, choice == current, mtm, move || {
                choice.save(mtm);
                if let Some(render) = again.borrow().as_ref() {
                    render();
                }
            }));
        }
        let card = vertical(0.0, mtm);
        card.addArrangedSubview(&padded(&choices, insets(22.0, 28.0, 20.0, 28.0)));
        content.addArrangedSubview(&section(&tr("Mode"), &[card.into_super()], mtm));
        let current_style = RadioStyle::stored();
        let style = RadioStyle::ALL.map(|choice| {
            let again = again.clone();
            crate::dubbing::choice_row(
                &tr(choice.name()),
                None,
                choice == current_style,
                mtm,
                move || {
                    if choice != RadioStyle::stored() {
                        choice.save();
                        crate::tabs::emit(crate::shell::ShellEvent::Radio(
                            crate::radio::Event::StyleChanged,
                        ));
                    }
                    if let Some(render) = again.borrow().as_ref() {
                        render();
                    }
                },
            )
        });
        content.addArrangedSubview(&section(&tr("Radio Style"), &style, mtm));
        let current_motion = RadioMotion::stored();
        let motion = RadioMotion::ALL.map(|choice| {
            let again = again.clone();
            crate::dubbing::choice_row(
                &tr(choice.name()),
                None,
                choice == current_motion,
                mtm,
                move || {
                    choice.save();
                    crate::tabs::emit(crate::shell::ShellEvent::Radio(
                        crate::radio::Event::MotionChanged,
                    ));
                    if let Some(render) = again.borrow().as_ref() {
                        render();
                    }
                },
            )
        });
        content.addArrangedSubview(&section(&tr("FM Motion"), &motion, mtm));
    }));
    if let Some(render) = render.borrow().as_ref() {
        render();
    }
}

fn phone_choice(
    choice: Interface,
    selected: bool,
    mtm: MainThreadMarker,
    handler: impl Fn() + 'static,
) -> Retained<UIView> {
    const WIDTH: f64 = 70.0;
    const HEIGHT: f64 = 136.0;
    const GAP: f64 = 5.0;
    let stack = vertical(10.0, mtm);
    stack.setAlignment(UIStackViewAlignment::Center);
    let ring = UIButton::new(mtm);
    ring.layer().setCornerRadius(16.0 + GAP);
    ring.layer()
        .setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
    // 环用底色画：一层字色，里面盖一层卡片色，留出 2pt。CGColor 不随深浅变，动态 UIColor 才会。
    if selected {
        ring.setBackgroundColor(Some(&UIColor::labelColor()));
        let inner = UIView::new(mtm);
        inner.setFrame(CGRect::new(
            CGPoint::new(2.0, 2.0),
            CGSize::new(WIDTH + GAP * 2.0 - 4.0, HEIGHT + GAP * 2.0 - 4.0),
        ));
        inner.setBackgroundColor(Some(&appearance_color(rgb(0xF1F0EF), rgb(0x1C1C1E))));
        inner.layer().setCornerRadius(16.0 + GAP - 2.0);
        inner
            .layer()
            .setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
        inner.setUserInteractionEnabled(false);
        ring.addSubview(&inner);
    }
    activate(
        &[
            ring.widthAnchor()
                .constraintEqualToConstant(WIDTH + GAP * 2.0),
            ring.heightAnchor()
                .constraintEqualToConstant(HEIGHT + GAP * 2.0),
        ],
        mtm,
    );
    let phone = UIView::new(mtm);
    phone.setFrame(CGRect::new(
        CGPoint::new(GAP, GAP),
        CGSize::new(WIDTH, HEIGHT),
    ));
    phone.layer().setCornerRadius(16.0);
    phone
        .layer()
        .setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
    // SAFETY: 只取一个固定颜色的 CGColor。
    let edge = unsafe { UIColor::colorWithWhite_alpha(0.5, 0.35).CGColor() };
    phone.layer().setBorderWidth(1.0 / 3.0);
    phone.layer().setBorderColor(Some(&edge));
    phone.setClipsToBounds(true);
    phone.setUserInteractionEnabled(false);
    let halves: &[(bool, f64, f64)] = match choice {
        Interface::Light => &[(false, 0.0, WIDTH)],
        Interface::Dark => &[(true, 0.0, WIDTH)],
        Interface::System => &[(false, 0.0, WIDTH / 2.0), (true, WIDTH / 2.0, WIDTH / 2.0)],
    };
    for &(dark, x, width) in halves {
        let half = UIView::new(mtm);
        half.setFrame(CGRect::new(
            CGPoint::new(x, 0.0),
            CGSize::new(width, HEIGHT),
        ));
        half.setClipsToBounds(true);
        let paper = if dark { rgb(0x1C1C1E) } else { rgb(0xF9F8F7) };
        half.setBackgroundColor(Some(&paper));
        let ink = if dark {
            UIColor::colorWithWhite_alpha(1.0, 0.28)
        } else {
            UIColor::colorWithWhite_alpha(0.0, 0.12)
        };
        // 画面里的「内容」：一个标题条、一张卡片、几行字，坐标相对整台手机，半边各自裁掉另一半。
        let bars = [
            (10.0, 18.0, 30.0, 6.0, 3.0),
            (10.0, 32.0, 50.0, 34.0, 7.0),
            (10.0, 76.0, 50.0, 4.0, 2.0),
            (10.0, 86.0, 42.0, 4.0, 2.0),
            (10.0, 96.0, 46.0, 4.0, 2.0),
        ];
        for (bx, by, bw, bh, radius) in bars {
            let bar = UIView::new(mtm);
            bar.setFrame(CGRect::new(CGPoint::new(bx - x, by), CGSize::new(bw, bh)));
            bar.setBackgroundColor(Some(&ink));
            bar.layer().setCornerRadius(radius);
            half.addSubview(&bar);
        }
        phone.addSubview(&half);
    }
    ring.addSubview(&phone);
    ring.setAccessibilityLabel(Some(&NSString::from_str(&tr(choice.name()))), mtm);
    ring.addAction_forControlEvents(&action(handler, mtm), UIControlEvents::TouchUpInside);
    stack.addArrangedSubview(&ring);
    let name_color = if selected {
        UIColor::labelColor()
    } else {
        caption()
    };
    let name = label(
        &tr(choice.name()),
        15.0,
        if selected {
            unsafe { UIFontWeightSemibold }
        } else {
            unsafe { UIFontWeightRegular }
        },
        &name_color,
        mtm,
    );
    stack.addArrangedSubview(&name);
    stack.into_super()
}

/// 头像、名字、邮箱，居中。点头像换照片，点名字改名。
fn profile_header(
    page: &AccountController,
    name: &str,
    avatar: Option<&Path>,
    email: Option<&str>,
    signed_in: bool,
) -> Retained<UIStackView> {
    const SIZE: f64 = 96.0;
    const BADGE: f64 = 32.0;
    let mtm = page.mtm();
    let header = vertical(0.0, mtm);
    header.setAlignment(UIStackViewAlignment::Center);

    let holder = UIView::new(mtm);
    let image = UIImageView::new(mtm);
    image.setContentMode(UIViewContentMode::ScaleAspectFill);
    image.setClipsToBounds(true);
    image.layer().setCornerRadius(SIZE * 0.24);
    image
        .layer()
        .setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
    let photo = avatar.and_then(|path| {
        UIImage::imageWithContentsOfFile(&NSString::from_str(&path.to_string_lossy()))
    });
    if let Some(photo) = &photo {
        image.setImage(Some(photo));
    } else {
        image.setBackgroundColor(Some(&placeholder_color(name)));
        let initial = name.chars().next().map(String::from).unwrap_or_default();
        let letter = label(
            &initial.to_uppercase(),
            40.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::whiteColor(),
            mtm,
        );
        letter.setTextAlignment(objc2_ui_kit::NSTextAlignment::Center);
        letter.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIZE, SIZE)));
        image.addSubview(&letter);
    }
    image.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIZE, SIZE)));
    holder.addSubview(&image);

    let badge = UIView::new(mtm);
    badge.setFrame(CGRect::new(
        CGPoint::new(SIZE - BADGE + 6.0, SIZE - BADGE + 6.0),
        CGSize::new(BADGE, BADGE),
    ));
    badge.setBackgroundColor(Some(&appearance_color(
        UIColor::whiteColor(),
        rgb(0x2C2C2E),
    )));
    badge.layer().setCornerRadius(BADGE / 2.0);
    badge.layer().setShadowOpacity(0.12);
    badge.layer().setShadowRadius(3.0);
    badge.layer().setShadowOffset(CGSize::new(0.0, 1.0));
    badge.setUserInteractionEnabled(false);
    let pen =
        UIImageView::initWithImage(UIImageView::alloc(mtm), symbol("pencil", 13.0).as_deref());
    unsafe { pen.setTintColor(Some(&ink())) };
    pen.setContentMode(UIViewContentMode::Center);
    pen.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(BADGE, BADGE)));
    badge.addSubview(&pen);

    let pick = UIButton::new(mtm);
    pick.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(SIZE, SIZE)));
    pick.setAccessibilityLabel(Some(&NSString::from_str(&tr("Change Photo"))), mtm);
    let mut items: Vec<Retained<UIMenuElement>> = Vec::new();
    let owner = Weak::from(page);
    items.push(
        menu_item(&tr("Choose Photo"), "photo.on.rectangle", mtm, move || {
            if let Some(owner) = owner.load() {
                choose_photo(&owner);
            }
        })
        .into_super(),
    );
    if photo.is_some() {
        let owner = Weak::from(page);
        let remove = menu_item(&tr("Remove Photo"), "trash", mtm, move || {
            let Some(owner) = owner.load() else {
                return;
            };
            let _ = Library::open(&owner.ivars().store.library)
                .and_then(|library| library.set_profile_avatar(None));
            owner.ivars().store.account_changed();
        });
        remove.setAttributes(UIMenuElementAttributes::Destructive);
        items.push(remove.into_super());
    }
    pick.setMenu(Some(&UIMenu::menuWithChildren(
        &NSArray::from_retained_slice(&items),
        mtm,
    )));
    pick.setShowsMenuAsPrimaryAction(true);
    holder.addSubview(&pick);
    holder.addSubview(&badge);
    activate(
        &[
            holder.widthAnchor().constraintEqualToConstant(SIZE),
            holder.heightAnchor().constraintEqualToConstant(SIZE),
        ],
        mtm,
    );
    header.addArrangedSubview(&holder);
    header.setCustomSpacing_afterView(16.0, &holder);

    let rename = UIButton::buttonWithType(UIButtonType::System, mtm);
    rename.setAttributedTitle_forState(
        Some(&styled(
            name,
            &UIFont::systemFontOfSize_weight(24.0, unsafe { UIFontWeightBold }),
            &UIColor::labelColor(),
        )),
        UIControlState::Normal,
    );
    unsafe { rename.setTintColor(Some(&UIColor::labelColor())) };
    rename.setAccessibilityHint(Some(&NSString::from_str(&tr("Rename"))), mtm);
    let owner = Weak::from(page);
    let current = name.to_owned();
    rename.addAction_forControlEvents(
        &action(
            move || {
                if let Some(owner) = owner.load() {
                    rename_prompt(&owner, &current);
                }
            },
            mtm,
        ),
        UIControlEvents::TouchUpInside,
    );
    header.addArrangedSubview(&rename);
    let subtitle = match (email, signed_in) {
        (Some(email), _) => email.to_owned(),
        (None, true) => String::new(),
        (None, false) => tr("Not signed in to the store"),
    };
    let subtitle = label(
        &subtitle,
        15.0,
        unsafe { UIFontWeightRegular },
        &caption(),
        mtm,
    );
    header.addArrangedSubview(&subtitle);
    header
}

pub(crate) fn menu_item(
    title: &str,
    icon: &str,
    mtm: MainThreadMarker,
    handler: impl Fn() + 'static,
) -> Retained<UIAction> {
    let handler = RcBlock::new(move |_: NonNull<UIAction>| handler());
    unsafe {
        UIAction::actionWithTitle_image_identifier_handler(
            &NSString::from_str(title),
            symbol(icon, 0.0).as_deref(),
            None,
            RcBlock::as_ptr(&handler),
            mtm,
        )
    }
}

/// 系统相册选择器不用相册权限；选好后进自己的裁切页（系统自带的裁切页按钮不跟 App 的语言）。
fn choose_photo(page: &AccountController) {
    let mtm = page.mtm();
    let picker = UIImagePickerController::new(mtm);
    // 弃用提示要换 PHPicker；PHPicker 要另引一个框架，换它没有好处。
    #[allow(deprecated)]
    picker.setSourceType(UIImagePickerControllerSourceType::PhotoLibrary);
    // SAFETY: AccountController 实现了两个委托协议；委托是弱引用，账户页开着时一直在。
    unsafe {
        picker.setDelegate(Some(
            ProtocolObject::<dyn UIImagePickerControllerDelegate>::from_ref(page).as_ref(),
        ))
    };
    modal(page, &picker, None);
}

/// 取图片里 `crop`（图片坐标，点）那一块，画成不超过 512 像素见方的 PNG。头像最大画到 96pt，512 够清楚。
fn avatar_png(image: &UIImage, crop: CGRect) -> Vec<u8> {
    // SAFETY: 只读图片的尺寸和倍率。
    let (size, scale) = unsafe { (image.size(), image.scale()) };
    let side = (crop.size.width * scale).clamp(1.0, 512.0);
    let format = UIGraphicsImageRendererFormat::preferredFormat();
    format.setScale(1.0);
    let renderer = UIGraphicsImageRenderer::initWithSize_format(
        UIGraphicsImageRenderer::alloc(),
        CGSize::new(side, side),
        &format,
    );
    let k = side / crop.size.width;
    let drawn = CGRect::new(
        CGPoint::new(-crop.origin.x * k, -crop.origin.y * k),
        CGSize::new(size.width * k, size.height * k),
    );
    let image = image.retain();
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        image.drawInRect(drawn);
    });
    // SAFETY: 绘制块只在这次调用里同步执行。
    let png = unsafe { renderer.PNGDataWithActions(RcBlock::as_ptr(&draw)) };
    png.to_vec()
}

/// 裁切页（照 quiet.md 的头像裁切）：一直是深色，整宽的正方形取景框竖直居中，框外压暗；
/// 拖动、双指缩放都交给 UIScrollView，最小缩放刚好铺满方框，最大是它的 6 倍。
struct Crop {
    image: Retained<UIImage>,
    page: Weak<AccountController>,
    scroll: RefCell<Option<Retained<UIScrollView>>>,
    photo: RefCell<Option<Retained<UIImageView>>>,
    square: std::cell::Cell<CGRect>,
}

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioAvatarCropController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Crop]
    struct CropController;

    unsafe impl NSObjectProtocol for CropController {}

    unsafe impl UIScrollViewDelegate for CropController {
        #[unsafe(method_id(viewForZoomingInScrollView:))]
        fn zooming(&self, _scroll: &UIScrollView) -> Option<Retained<UIView>> {
            self.ivars().photo.borrow().clone().map(Retained::into_super)
        }
    }

    impl CropController {
        #[unsafe(method(viewDidLayoutSubviews))]
        fn layout(&self) {
            unsafe {
                let _: () = msg_send![super(self), viewDidLayoutSubviews];
            }
            if self.ivars().scroll.borrow().is_none() {
                self.build();
            }
        }
    }
);

impl CropController {
    fn build(&self) {
        let mtm = self.mtm();
        let Some(view) = self.view() else {
            return;
        };
        let bounds = view.bounds();
        let safe = view.safeAreaInsets();
        let side = bounds.size.width;
        let square = CGRect::new(
            CGPoint::new(0.0, ((bounds.size.height - side) / 2.0).round()),
            CGSize::new(side, side),
        );
        self.ivars().square.set(square);
        let image = &self.ivars().image;
        // SAFETY: 只读图片的尺寸。
        let size = unsafe { image.size() };

        let scroll = UIScrollView::new(mtm);
        scroll.setFrame(bounds);
        scroll.setShowsHorizontalScrollIndicator(false);
        scroll.setShowsVerticalScrollIndicator(false);
        scroll.setContentInsetAdjustmentBehavior(
            objc2_ui_kit::UIScrollViewContentInsetAdjustmentBehavior::Never,
        );
        scroll.setAlwaysBounceVertical(true);
        scroll.setAlwaysBounceHorizontal(true);
        // 内容只能拖到图片边缘贴着方框边缘：上下各留出方框以外的那段。
        scroll.setContentInset(objc2_ui_kit::UIEdgeInsets {
            top: square.origin.y,
            left: 0.0,
            bottom: bounds.size.height - square.origin.y - side,
            right: 0.0,
        });
        let photo = UIImageView::initWithImage(UIImageView::alloc(mtm), Some(image));
        photo.setFrame(CGRect::new(CGPoint::ZERO, size));
        scroll.addSubview(&photo);
        // 缩放要先有委托交出被缩放的视图，所以先存好图片视图、设委托，再设缩放比例。
        self.ivars().photo.replace(Some(photo.clone()));
        // SAFETY: 委托是这个控制器自己，裁切页开着时一直在。
        unsafe { scroll.setDelegate(Some(ProtocolObject::from_ref(self))) };

        scroll.setContentSize(size);
        let fill = side / size.width.min(size.height);
        scroll.setMinimumZoomScale(fill);
        scroll.setMaximumZoomScale(fill * 6.0);
        scroll.setZoomScale(fill);
        scroll.setContentOffset(CGPoint::new(
            (size.width * fill - side) / 2.0,
            (size.height * fill - side) / 2.0 - square.origin.y,
        ));
        view.addSubview(&scroll);

        for band in [
            CGRect::new(CGPoint::ZERO, CGSize::new(side, square.origin.y)),
            CGRect::new(
                CGPoint::new(0.0, square.origin.y + side),
                CGSize::new(side, bounds.size.height - square.origin.y - side),
            ),
        ] {
            let dim = UIView::new(mtm);
            dim.setFrame(band);
            dim.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.0, 0.5)));
            dim.setUserInteractionEnabled(false);
            view.addSubview(&dim);
        }
        let frame = UIView::new(mtm);
        frame.setFrame(square);
        frame.layer().setBorderWidth(1.0);
        // SAFETY: 只取一个固定颜色的 CGColor。
        let edge = unsafe { UIColor::colorWithWhite_alpha(1.0, 0.6).CGColor() };
        frame.layer().setBorderColor(Some(&edge));
        frame.setUserInteractionEnabled(false);
        view.addSubview(&frame);

        let title = label(
            &tr("Move and Scale"),
            17.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::whiteColor(),
            mtm,
        );
        title.setTextAlignment(objc2_ui_kit::NSTextAlignment::Center);
        title.setFrame(CGRect::new(
            CGPoint::new(0.0, safe.top + 38.0),
            CGSize::new(side, 24.0),
        ));
        view.addSubview(&title);

        let bar_height = 73.0 + safe.bottom;
        let bar = UIView::new(mtm);
        bar.setFrame(CGRect::new(
            CGPoint::new(0.0, bounds.size.height - bar_height),
            CGSize::new(side, bar_height),
        ));
        bar.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.0, 0.55)));
        view.addSubview(&bar);
        let owner = Weak::from(self);
        let cancel = crop_button(
            &tr("Cancel"),
            unsafe { UIFontWeightRegular },
            mtm,
            move || {
                if let Some(owner) = owner.load() {
                    owner.dismissViewControllerAnimated_completion(true, None);
                }
            },
        );
        cancel.setFrame(CGRect::new(
            CGPoint::new(12.0, 0.0),
            CGSize::new(100.0, 73.0),
        ));
        cancel.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
        bar.addSubview(&cancel);
        let owner = Weak::from(self);
        let choose = crop_button(
            &tr("Choose"),
            unsafe { UIFontWeightSemibold },
            mtm,
            move || {
                if let Some(owner) = owner.load() {
                    owner.choose();
                }
            },
        );
        choose.setFrame(CGRect::new(
            CGPoint::new(side - 112.0, 0.0),
            CGSize::new(100.0, 73.0),
        ));
        choose.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Trailing);
        bar.addSubview(&choose);

        self.ivars().scroll.replace(Some(scroll));
    }

    fn choose(&self) {
        let state = self.ivars();
        let Some(scroll) = state.scroll.borrow().clone() else {
            return;
        };
        let square = state.square.get();
        let zoom = scroll.zoomScale();
        let offset = scroll.contentOffset();
        let crop = CGRect::new(
            CGPoint::new(
                (offset.x + square.origin.x) / zoom,
                (offset.y + square.origin.y) / zoom,
            ),
            CGSize::new(square.size.width / zoom, square.size.height / zoom),
        );
        let png = avatar_png(&state.image, crop);
        let page = state.page.load();
        self.dismissViewControllerAnimated_completion(true, None);
        let Some(page) = page else {
            return;
        };
        let saved = Library::open(&page.ivars().store.library)
            .and_then(|library| library.set_profile_avatar(Some(&png)));
        page.ivars().store.account_changed();
        if saved.is_err() {
            alert(
                &page,
                &tr("Couldn’t Save"),
                &tr("The photo couldn’t be saved on this iPhone."),
            );
        }
    }
}

fn crop_button(
    title: &str,
    weight: objc2_ui_kit::UIFontWeight,
    mtm: MainThreadMarker,
    handler: impl Fn() + 'static,
) -> Retained<UIButton> {
    let button = UIButton::buttonWithType(UIButtonType::System, mtm);
    unsafe { button.setTintColor(Some(&UIColor::whiteColor())) };
    button.setAttributedTitle_forState(
        Some(&styled(
            title,
            &UIFont::systemFontOfSize_weight(17.0, weight),
            &UIColor::whiteColor(),
        )),
        UIControlState::Normal,
    );
    button.addAction_forControlEvents(&action(handler, mtm), UIControlEvents::TouchUpInside);
    button
}

fn present_crop(page: &AccountController, image: &UIImage) {
    let mtm = page.mtm();
    let crop = CropController::alloc(mtm).set_ivars(Crop {
        image: image.retain(),
        page: Weak::from(page),
        scroll: RefCell::new(None),
        photo: RefCell::new(None),
        square: std::cell::Cell::new(CGRect::ZERO),
    });
    let crop: Retained<CropController> = unsafe { msg_send![super(crop), init] };
    crop.view()
        .expect("Crop view")
        .setBackgroundColor(Some(&UIColor::blackColor()));
    crop.setOverrideUserInterfaceStyle(objc2_ui_kit::UIUserInterfaceStyle::Dark);
    // 拖图片时容易误触下滑收起。
    crop.setModalInPresentation(true);
    crop.setModalPresentationStyle(UIModalPresentationStyle::FullScreen);
    modal(page, &crop, None);
}

fn rename_prompt(page: &AccountController, current: &str) {
    let mtm = page.mtm();
    let dialog = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(&tr("Name"))),
        Some(&NSString::from_str(&tr("Shown on your account."))),
        UIAlertControllerStyle::Alert,
        mtm,
    );
    let current = current.to_owned();
    let configure = RcBlock::new(move |field: NonNull<UITextField>| {
        let field = unsafe { field.as_ref() };
        field.setText(Some(&NSString::from_str(&current)));
        field.setClearButtonMode(UITextFieldViewMode::WhileEditing);
        unsafe {
            set_text_input_trait(
                field,
                sel!(setAutocapitalizationType:),
                UITextAutocapitalizationType::Words.0,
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
    let owner = Weak::from(page);
    let fields = Weak::from(&*dialog);
    let save = RcBlock::new(move |_: NonNull<UIAlertAction>| {
        let (Some(owner), Some(dialog)) = (owner.load(), fields.load()) else {
            return;
        };
        let Some(field) = dialog.textFields().and_then(|fields| fields.firstObject()) else {
            return;
        };
        let name = field_text(&field);
        let _ = Library::open(&owner.ivars().store.library)
            .and_then(|library| library.set_profile_name(Some(&name)));
        owner.ivars().store.account_changed();
    });
    let save = UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("Save"))),
        UIAlertActionStyle::Default,
        Some(&save),
        mtm,
    );
    dialog.addAction(&save);
    dialog.setPreferredAction(Some(&save));
    modal(page, &dialog, None);
}

/// 分组：18pt 粗体标题，下面一张不描边的圆角卡片，行间 1 像素的线（照 quiet.md 的设置页）。
pub(crate) fn section(
    title: &str,
    rows: &[Retained<UIView>],
    mtm: MainThreadMarker,
) -> Retained<UIStackView> {
    let group = vertical(10.0, mtm);
    if !title.is_empty() {
        let title = label(title, 18.0, unsafe { UIFontWeightBold }, &ink(), mtm);
        group.addArrangedSubview(&padded(&title, insets(0.0, 36.0, 0.0, 36.0)));
    }
    let card = vertical(0.0, mtm);
    card.setBackgroundColor(Some(&appearance_color(
        UIColor::colorWithWhite_alpha(0.0, 0.03),
        rgb(0x1C1C1E),
    )));
    card.layer().setCornerRadius(20.0);
    card.layer()
        .setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
    card.setClipsToBounds(true);
    for (index, row) in rows.iter().enumerate() {
        if index != 0 {
            let line = UIView::new(mtm);
            line.setBackgroundColor(Some(&appearance_color(
                UIColor::colorWithWhite_alpha(0.0, 0.045),
                UIColor::colorWithWhite_alpha(1.0, 0.08),
            )));
            line.heightAnchor()
                .constraintEqualToConstant(1.0 / 3.0)
                .setActive(true);
            card.addArrangedSubview(&padded(&line, insets(0.0, 18.0, 0.0, 0.0)));
        }
        card.addArrangedSubview(row);
    }
    group.addArrangedSubview(&padded(&card, insets(0.0, 18.0, 0.0, 18.0)));
    group
}

pub(crate) fn value_row(title: &str, value: &str, mtm: MainThreadMarker) -> Retained<UIView> {
    let row = horizontal(16.0, mtm);
    row.setDirectionalLayoutMargins(insets(12.0, 18.0, 12.0, 18.0));
    row.setLayoutMarginsRelativeArrangement(true);
    row.heightAnchor()
        .constraintGreaterThanOrEqualToConstant(56.0)
        .setActive(true);
    let title = label(title, 17.0, unsafe { UIFontWeightRegular }, &ink(), mtm);
    title
        .setContentCompressionResistancePriority_forAxis(751.0, UILayoutConstraintAxis::Horizontal);
    row.addArrangedSubview(&title);
    let value = label(value, 17.0, unsafe { UIFontWeightRegular }, &caption(), mtm);
    value.setTextAlignment(objc2_ui_kit::NSTextAlignment::Right);
    value.setLineBreakMode(objc2_ui_kit::NSLineBreakMode::ByTruncatingMiddle);
    value.setContentHuggingPriority_forAxis(1.0, UILayoutConstraintAxis::Horizontal);
    row.addArrangedSubview(&value);
    row.into_super()
}

/// 剩几次是主角，限额和已用放旁边，下面一条进度：一眼看出今天还能下几本。
fn quota_row(quota: &store::DownloadQuota, mtm: MainThreadMarker) -> Retained<UIView> {
    let (Some(remaining), Some(limit)) = (quota.daily_remaining(), quota.daily_limit) else {
        return value_row(&tr("Daily download quota unavailable."), "", mtm);
    };
    let row = vertical(12.0, mtm);
    row.setDirectionalLayoutMargins(insets(16.0, 18.0, 18.0, 18.0));
    row.setLayoutMarginsRelativeArrangement(true);
    let line = horizontal(16.0, mtm);
    line.setAlignment(UIStackViewAlignment::LastBaseline);
    let count = UILabel::new(mtm);
    let number = styled(
        &remaining.to_string(),
        &UIFont::monospacedDigitSystemFontOfSize_weight(34.0, unsafe { UIFontWeightBold }),
        &UIColor::labelColor(),
    );
    number.appendAttributedString(&styled(
        &format!(" {}", tr("left")),
        &UIFont::systemFontOfSize_weight(17.0, unsafe { UIFontWeightRegular }),
        &ink(),
    ));
    count.setAttributedText(Some(&number));
    line.addArrangedSubview(&count);
    let used = quota.daily_used.unwrap_or(0) as usize;
    let detail = label(
        &tr_numbers("{0} of {1} used", &[used, limit as usize]),
        15.0,
        unsafe { UIFontWeightRegular },
        &caption(),
        mtm,
    );
    detail.setTextAlignment(objc2_ui_kit::NSTextAlignment::Right);
    detail.setContentHuggingPriority_forAxis(1.0, UILayoutConstraintAxis::Horizontal);
    line.addArrangedSubview(&detail);
    row.addArrangedSubview(&line);

    let track = UIView::new(mtm);
    track.setBackgroundColor(Some(&appearance_color(
        UIColor::colorWithWhite_alpha(0.0, 0.07),
        UIColor::colorWithWhite_alpha(1.0, 0.12),
    )));
    track.layer().setCornerRadius(3.0);
    track.setClipsToBounds(true);
    let fill = UIView::new(mtm);
    fill.setBackgroundColor(Some(&UIColor::labelColor()));
    fill.layer().setCornerRadius(3.0);
    fill.setTranslatesAutoresizingMaskIntoConstraints(false);
    track.addSubview(&fill);
    let share = if limit == 0 {
        0.0
    } else {
        f64::from(remaining) / f64::from(limit)
    };
    activate(
        &[
            track.heightAnchor().constraintEqualToConstant(6.0),
            fill.leadingAnchor()
                .constraintEqualToAnchor(&track.leadingAnchor()),
            fill.topAnchor().constraintEqualToAnchor(&track.topAnchor()),
            fill.bottomAnchor()
                .constraintEqualToAnchor(&track.bottomAnchor()),
            fill.widthAnchor()
                .constraintEqualToAnchor_multiplier(&track.widthAnchor(), share),
        ],
        mtm,
    );
    row.addArrangedSubview(&track);
    row.setAccessibilityElementsHidden(true, mtm);
    let summary = UIView::new(mtm);
    summary.setIsAccessibilityElement(true, mtm);
    summary.setAccessibilityLabel(
        Some(&NSString::from_str(&tr_numbers(
            if limit == 1 {
                "{0} of {1} download left today"
            } else {
                "{0} of {1} downloads left today"
            },
            &[remaining as usize, limit as usize],
        ))),
        mtm,
    );
    let wrapper = vertical(0.0, mtm);
    wrapper.addArrangedSubview(&row);
    wrapper.addSubview(&summary);
    summary.setTranslatesAutoresizingMaskIntoConstraints(false);
    activate(
        &[
            summary
                .topAnchor()
                .constraintEqualToAnchor(&wrapper.topAnchor()),
            summary
                .bottomAnchor()
                .constraintEqualToAnchor(&wrapper.bottomAnchor()),
            summary
                .leadingAnchor()
                .constraintEqualToAnchor(&wrapper.leadingAnchor()),
            summary
                .trailingAnchor()
                .constraintEqualToAnchor(&wrapper.trailingAnchor()),
        ],
        mtm,
    );
    wrapper.into_super()
}

pub(crate) enum Tone {
    Plain,
    Danger,
}

pub(crate) fn action_row(
    title: &str,
    tone: Tone,
    mtm: MainThreadMarker,
    handler: impl Fn() + 'static,
) -> Retained<UIView> {
    let color = match tone {
        Tone::Plain => UIColor::labelColor(),
        Tone::Danger => UIColor::systemRedColor(),
    };
    let button = UIButton::buttonWithType(UIButtonType::System, mtm);
    button.setAttributedTitle_forState(
        Some(&styled(
            title,
            &UIFont::systemFontOfSize_weight(17.0, unsafe { UIFontWeightSemibold }),
            &color,
        )),
        UIControlState::Normal,
    );
    unsafe { button.setTintColor(Some(&color)) };
    button
        .heightAnchor()
        .constraintEqualToConstant(54.0)
        .setActive(true);
    button.addAction_forControlEvents(&action(handler, mtm), UIControlEvents::TouchUpInside);
    button.into_super().into_super()
}

fn footer(mtm: MainThreadMarker) -> Retained<UIView> {
    let footer = vertical(6.0, mtm);
    footer.setAlignment(UIStackViewAlignment::Center);
    footer.setDirectionalLayoutMargins(insets(36.0, 0.0, 48.0, 0.0));
    footer.setLayoutMarginsRelativeArrangement(true);
    let mark = UILabel::new(mtm);
    let wordmark = styled(
        "LECTIO",
        &UIFont::systemFontOfSize_weight(22.0, unsafe { UIFontWeightBlack }),
        &appearance_color(rgb(0xD6D6D6), rgb(0x3A3A3C)),
    );
    // SAFETY: 字距属性的值是 NSNumber。
    unsafe {
        wordmark.addAttribute_value_range(
            NSKernAttributeName,
            &NSNumber::new_f64(3.0),
            NSRange::new(0, wordmark.length()),
        );
    }
    mark.setAttributedText(Some(&wordmark));
    footer.addArrangedSubview(&mark);
    let version = objc2_foundation::NSBundle::mainBundle()
        .objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString"))
        .and_then(|value| value.downcast::<NSString>().ok());
    if let Some(version) = version {
        footer.addArrangedSubview(&label(
            &localized_fields("Version {0}", &[&version.to_string()]),
            14.0,
            unsafe { UIFontWeightRegular },
            &appearance_color(rgb(0xB6B6B5), rgb(0x636366)),
            mtm,
        ));
    }
    footer.into_super()
}

pub(crate) fn rgb(hex: u32) -> Retained<UIColor> {
    let channel = |shift: u32| f64::from((hex >> shift) & 0xFF) / 255.0;
    UIColor::colorWithRed_green_blue_alpha(channel(16), channel(8), channel(0), 1.0)
}

pub(crate) fn ink() -> Retained<UIColor> {
    appearance_color(rgb(0x4A4C4D), UIColor::colorWithWhite_alpha(1.0, 0.82))
}

pub(crate) fn caption() -> Retained<UIColor> {
    appearance_color(rgb(0x737477), UIColor::colorWithWhite_alpha(1.0, 0.55))
}

/// 没有照片时按名字取一个柔和的颜色，同一个名字总是同一个颜色。
fn placeholder_color(name: &str) -> Retained<UIColor> {
    let hash = Sha256::digest(name.as_bytes());
    let hue = f64::from(u16::from_le_bytes([hash[0], hash[1]])) / f64::from(u16::MAX);
    UIColor::colorWithHue_saturation_brightness_alpha(hue, 0.32, 0.78, 1.0)
}
