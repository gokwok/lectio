use objc2::sel;
use std::ptr::{NonNull, null, null_mut};

use block2::RcBlock;
use lectio_core::library::{Library, PageTurn, ReaderSettings};
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableDictionary, CFRetained, CFString, CFType,
};
use objc2_security::{
    SecItemAdd, SecItemCopyMatching, SecItemDelete, SecItemUpdate, errSecDuplicateItem,
    errSecItemNotFound, errSecSuccess, kSecAttrAccessible,
    kSecAttrAccessibleWhenUnlockedThisDeviceOnly, kSecAttrAccount, kSecAttrService, kSecClass,
    kSecClassGenericPassword, kSecReturnData, kSecValueData,
};
use objc2_ui_kit::{
    UIAction, UIKeyboardType, UIMenu, UIMenuElement, UIMenuElementState, UIModalPresentationStyle,
    UIReturnKeyType, UITextAutocapitalizationType, UITextBorderStyle, UITextContentTypePassword,
    UITextContentTypeUsername, UITextField,
};

use super::*;
use crate::native::{field_text, set_text_input_trait};
use crate::reader::{FONT_SIZES, Reader};
use crate::theme::THEMES;

fn item_query(domain: &str) -> CFRetained<CFMutableDictionary<CFString, CFType>> {
    let service = CFString::from_str("com.gokwok.lectio.store.session");
    let account = CFString::from_str(domain);
    let query = CFMutableDictionary::<CFString, CFType>::with_capacity(5);
    unsafe {
        query.set(kSecClass, kSecClassGenericPassword);
        query.set(kSecAttrService, &service);
        query.set(kSecAttrAccount, &account);
    }
    query
}

pub(super) fn read_session(domain: &str) -> anyhow::Result<Option<Session>> {
    let query = item_query(domain);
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
    let (user_id, user_key) = serde_json::from_slice(unsafe { data.as_bytes_unchecked() })?;
    Ok(Some(Session { user_id, user_key }))
}

fn write_session(domain: &str, session: &Session) -> anyhow::Result<()> {
    let data = CFData::from_bytes(&serde_json::to_vec(&(&session.user_id, &session.user_key))?);
    let query = item_query(domain);
    let add = item_query(domain);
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

impl Store {
    pub(crate) fn present_account(self: &Rc<Self>, presenter: &UIViewController) {
        let mtm = presenter.mtm();
        let account = UIViewController::new(mtm);
        let (_, content) = page(
            &account,
            &tr("Account"),
            23.0,
            insets(12.0, 17.0, 24.0, 17.0),
        );
        account
            .view()
            .expect("Account view")
            .setBackgroundColor(Some(&UIColor::systemGroupedBackgroundColor()));
        account
            .navigationItem()
            .setRightBarButtonItem(Some(&close_item(&account)));
        let nav = navigation(&account, false);
        nav.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
        let render = {
            let account = Weak::from(&*account);
            let content = Weak::from(&*content);
            let store = Rc::downgrade(self);
            move || {
                if let (Some(store), Some(account), Some(content)) =
                    (store.upgrade(), account.load(), content.load())
                {
                    account_content(&store, &account, &content);
                }
            }
        };
        render();
        self.observe_account(&account, render);
        modal(presenter, &nav, None);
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
                    write_session(&domain, &session)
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

fn account_content(store: &Rc<Store>, controller: &UIViewController, content: &UIStackView) {
    let mtm = controller.mtm();
    remove_content(content);
    let identity = vertical(11.0, mtm);
    identity.setDirectionalLayoutMargins(insets(12.0, 10.0, 12.0, 10.0));
    identity.setLayoutMarginsRelativeArrangement(true);
    identity.setBackgroundColor(Some(&UIColor::secondarySystemGroupedBackgroundColor()));
    identity.layer().setCornerRadius(24.0);
    let name = horizontal(13.0, mtm);
    let avatar = UIImageView::initWithImage(
        UIImageView::alloc(mtm),
        symbol("person.crop.circle.fill", 54.0).as_deref(),
    );
    unsafe { avatar.setTintColor(Some(&UIColor::labelColor())) };
    avatar.setContentMode(UIViewContentMode::ScaleAspectFit);
    activate(
        &[
            avatar.widthAnchor().constraintEqualToConstant(56.0),
            avatar.heightAnchor().constraintEqualToConstant(56.0),
        ],
        mtm,
    );
    name.addArrangedSubview(&avatar);
    let labels = vertical(3.0, mtm);
    labels.addArrangedSubview(&text("Z-Library", 18.0, mtm));
    let session = store.session();
    let keychain_error = store.session.borrow().is_err();
    labels.addArrangedSubview(&secondary(
        &tr(if keychain_error {
            "Account unavailable"
        } else if session.is_some() {
            "Signed in"
        } else {
            "Signed out"
        }),
        15.0,
        mtm,
    ));
    name.addArrangedSubview(&labels);
    identity.addArrangedSubview(&name);
    content.addArrangedSubview(&identity);
    let owner = Weak::from(controller);
    let account_store = store.clone();
    let account_actions = vertical(0.0, mtm);
    account_actions.setBackgroundColor(Some(&UIColor::secondarySystemGroupedBackgroundColor()));
    account_actions.layer().setCornerRadius(24.0);
    if let Some(session) = session {
        let quota = secondary(&tr("Checking download quota…"), 15.0, mtm);
        identity.addArrangedSubview(&quota);
        let target = Weak::from(&*quota);
        let domain = store.domain.clone();
        store.run(
            move || store::profile(&domain, &session),
            move |result| {
                if let Some(label) = target.load() {
                    let text = match result {
                        Ok(quota) => match (quota.daily_remaining(), quota.daily_limit) {
                            (Some(remaining), Some(limit)) => tr_numbers(
                                if limit == 1 {
                                    "{0} of {1} download left today"
                                } else {
                                    "{0} of {1} downloads left today"
                                },
                                &[remaining as usize, limit as usize],
                            ),
                            _ => tr("Daily download quota unavailable."),
                        },
                        Err(_) => tr("Couldn’t check the download quota."),
                    };
                    label.setText(Some(&NSString::from_str(&text)));
                }
            },
        );
        account_actions.addArrangedSubview(&button(
            &tr("Sign Out"),
            false,
            move || {
                let query = item_query(&account_store.domain);
                let status = unsafe { SecItemDelete(query.as_opaque()) };
                if status == errSecSuccess || status == errSecItemNotFound {
                    account_store.update_session(Ok(None));
                } else if let Some(owner) = owner.load() {
                    alert(
                        &owner,
                        &tr("Couldn’t Sign Out"),
                        &tr("The session couldn’t be removed from Keychain."),
                    );
                }
            },
            mtm,
        ));
    } else if keychain_error {
        account_actions.addArrangedSubview(&button(
            &tr("Try Again"),
            false,
            move || {
                account_store.update_session(read_session(&account_store.domain));
            },
            mtm,
        ));
    } else {
        account_actions.addArrangedSubview(&button(
            &tr("Sign In"),
            false,
            move || {
                if let Some(owner) = owner.load() {
                    account_store.present_sign_in(&owner, None);
                }
            },
            mtm,
        ));
    }
    let preferences = vertical(7.0, mtm);
    preferences.addArrangedSubview(&padded(
        &secondary(&tr("READING PREFERENCES"), 13.0, mtm),
        insets(0.0, 12.0, 0.0, 12.0),
    ));
    let rows = vertical(0.0, mtm);
    rows.setBackgroundColor(Some(&UIColor::secondarySystemGroupedBackgroundColor()));
    rows.layer().setCornerRadius(24.0);
    reading_preferences(store, controller, &rows);
    preferences.addArrangedSubview(&rows);
    content.addArrangedSubview(&preferences);
    content.addArrangedSubview(&account_actions);
}

fn page_turn_name(turn: PageTurn) -> &'static str {
    match turn {
        PageTurn::Slide => "Slide",
        PageTurn::Curl => "Curl",
        PageTurn::FastFade => "Fast Fade",
        PageTurn::Scroll => "Scroll",
    }
}

fn reading_preferences(store: &Rc<Store>, controller: &UIViewController, content: &UIStackView) {
    let mtm = controller.mtm();
    let Ok(settings) = Library::open(&store.library)
        .and_then(|library| library.reader_settings(Reader::default_settings()))
    else {
        content.addArrangedSubview(&secondary(
            &tr("Couldn’t read the local preferences."),
            15.0,
            mtm,
        ));
        return;
    };

    enum Preference {
        Theme(String),
        FontSize(f32),
        PageTurn(PageTurn),
    }
    impl Preference {
        fn apply(&self, settings: &mut ReaderSettings) {
            match self {
                Self::Theme(theme) => settings.theme.clone_from(theme),
                Self::FontSize(size) => settings.font_size = *size,
                Self::PageTurn(turn) => settings.page_turn = *turn,
            }
        }
    }

    let turns = [
        PageTurn::Slide,
        PageTurn::Curl,
        PageTurn::FastFade,
        PageTurn::Scroll,
    ];
    let size_label =
        |size: f32| localized_fields("{0} pt", &[&localized_decimal(size.into(), 0, 3)]);
    let groups = [
        (
            "Theme",
            tr(&settings.theme),
            THEMES
                .iter()
                .map(|theme| (tr(theme.name), Preference::Theme(theme.name.to_owned())))
                .collect::<Vec<_>>(),
        ),
        (
            "Text Size",
            size_label(settings.font_size),
            FONT_SIZES
                .iter()
                .map(|&size| (size_label(size), Preference::FontSize(size)))
                .collect(),
        ),
        (
            "Page Turn",
            tr(page_turn_name(settings.page_turn)),
            turns
                .into_iter()
                .map(|turn| (tr(page_turn_name(turn)), Preference::PageTurn(turn)))
                .collect(),
        ),
    ];
    for (index, (title, current, choices)) in groups.into_iter().enumerate() {
        if index != 0 {
            let separator = UIView::new(mtm);
            separator.setBackgroundColor(Some(&UIColor::separatorColor()));
            separator
                .heightAnchor()
                .constraintEqualToConstant(0.5)
                .setActive(true);
            content.addArrangedSubview(&padded(&separator, insets(0.0, 16.0, 0.0, 16.0)));
        }
        let row = horizontal(10.0, mtm);
        row.setDirectionalLayoutMargins(insets(5.0, 16.0, 5.0, 12.0));
        row.setLayoutMarginsRelativeArrangement(true);
        let title = tr(title);
        let name = text(&title, 17.0, mtm);
        name.setIsAccessibilityElement(false, mtm);
        row.addArrangedSubview(&name);
        let select = UIButton::new(mtm);
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        config.setTitle(Some(&NSString::from_str(&current)));
        config.setImage(symbol("chevron.up.chevron.down", 10.0).as_deref());
        config.setImagePlacement(objc2_ui_kit::NSDirectionalRectEdge::Trailing);
        config.setImagePadding(8.0);
        config.setContentInsets(insets(0.0, 0.0, 0.0, 0.0));
        config.setBaseForegroundColor(Some(&UIColor::secondaryLabelColor()));
        select.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Trailing);
        select
            .heightAnchor()
            .constraintEqualToConstant(42.0)
            .setActive(true);
        select.setConfiguration(Some(&config));
        select.setAccessibilityLabel(Some(&NSString::from_str(&title)), mtm);
        select.setAccessibilityValue(Some(&NSString::from_str(&current)), mtm);
        select
            .widthAnchor()
            .constraintGreaterThanOrEqualToConstant(115.0)
            .setActive(true);
        let mut items: Vec<Retained<UIMenuElement>> = Vec::new();
        for (name, preference) in choices {
            let store = store.clone();
            let owner = Weak::from(controller);
            let handler = block2::RcBlock::new(move |_: NonNull<UIAction>| {
                let save = Library::open(&store.library).and_then(|library| {
                    let mut settings = library.reader_settings(Reader::default_settings())?;
                    preference.apply(&mut settings);
                    library.save_reader_settings(&settings)
                });
                if save.is_ok() {
                    store.account_changed();
                } else if let Some(owner) = owner.load() {
                    alert(
                        &owner,
                        &tr("Couldn’t Save"),
                        &tr("Your reading preferences couldn’t be saved."),
                    );
                }
            });
            let item = unsafe {
                UIAction::actionWithTitle_image_identifier_handler(
                    &NSString::from_str(&name),
                    None,
                    None,
                    block2::RcBlock::as_ptr(&handler),
                    mtm,
                )
            };
            if name == current {
                item.setState(UIMenuElementState::On);
            }
            items.push(item.into_super());
        }
        select.setMenu(Some(&UIMenu::menuWithChildren(
            &NSArray::from_retained_slice(&items),
            mtm,
        )));
        select.setShowsMenuAsPrimaryAction(true);
        row.addArrangedSubview(&select);
        content.addArrangedSubview(&row);
    }
}
