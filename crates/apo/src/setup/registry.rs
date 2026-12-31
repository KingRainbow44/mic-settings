use std::ptr::null_mut;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD,
    REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RegCreateKeyExW,
    RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use windows::core::{Error, HSTRING, Owned, PCWSTR, PWSTR};

use crate::setup::error::Reason;

const LONGEST_KEY_NAME: usize = 255;

/// A value as the registry stores it, so a restored one is the same to the byte.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Data {
    kind: u32,
    bytes: Vec<u8>,
}

impl Data {
    pub(super) fn text(text: &str) -> Self {
        Self::letters(REG_SZ, text.encode_utf16().chain([0]))
    }

    pub(super) fn one_text_list(text: &str) -> Self {
        Self::letters(REG_MULTI_SZ, text.encode_utf16().chain([0, 0]))
    }

    pub(super) fn number(number: u32) -> Self {
        Self {
            kind: REG_DWORD.0,
            bytes: number.to_le_bytes().to_vec(),
        }
    }

    fn letters(kind: REG_VALUE_TYPE, letters: impl Iterator<Item = u16>) -> Self {
        Self {
            kind: kind.0,
            bytes: letters.flat_map(u16::to_le_bytes).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Value {
    pub(super) key: String,
    /// Empty for the key's default value.
    pub(super) name: String,
    pub(super) data: Data,
}

/// One root of the registry. Tests work under a key of their own instead.
pub(super) struct Registry {
    root: HKEY,
    prefix: String,
}

impl Registry {
    pub(super) fn of_this_pc() -> Self {
        Self { root: HKEY_LOCAL_MACHINE, prefix: String::new() }
    }

    fn open(&self, key: &str, rights: REG_SAM_FLAGS) -> Result<Option<Owned<HKEY>>, Reason> {
        let path = HSTRING::from(format!("{}{key}", self.prefix));
        let mut handle = HKEY(null_mut());
        // SAFETY: the path and the handle outlive the call.
        let result = unsafe { RegOpenKeyExW(self.root, &path, None, rights, &mut handle) };
        if result == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }

        result
            .ok()
            .map_err(failed(format!("opening the registry key {key}")))?;
        // SAFETY: the call succeeded, so the handle is ours to close.
        Ok(Some(unsafe { Owned::new(handle) }))
    }

    pub(super) fn has_key(&self, key: &str) -> Result<bool, Reason> {
        Ok(self.open(key, KEY_QUERY_VALUE)?.is_some())
    }

    /// `None` when the value or its key isn't there.
    pub(super) fn read(&self, key: &str, name: &str) -> Result<Option<Data>, Reason> {
        let Some(handle) = self.open(key, KEY_QUERY_VALUE)? else {
            return Ok(None);
        };

        let wide_name = HSTRING::from(name);
        let mut bytes = Vec::new();
        loop {
            let mut kind = REG_VALUE_TYPE::default();
            let mut byte_count = bytes.len() as u32;
            // SAFETY: the buffer is as long as the count says, and everything outlives the call.
            let result = unsafe {
                RegQueryValueExW(
                    *handle,
                    &wide_name,
                    None,
                    Some(&mut kind),
                    Some(bytes.as_mut_ptr()),
                    Some(&mut byte_count),
                )
            };
            bytes.resize(byte_count as usize, 0);
            match result {
                ERROR_FILE_NOT_FOUND => return Ok(None),
                // Now the buffer is long enough, unless somebody just wrote a longer value.
                ERROR_MORE_DATA => {}
                result => {
                    result
                        .ok()
                        .map_err(failed(format!("reading the registry value {name}")))?;
                    return Ok(Some(Data { kind: kind.0, bytes }));
                }
            }
        }
    }

    /// Creates the key when it's missing.
    pub(super) fn write(&self, value: &Value) -> Result<(), Reason> {
        // Administrators may set the effects of a microphone, but not create keys there.
        let handle = match self.open(&value.key, KEY_QUERY_VALUE | KEY_SET_VALUE)? {
            Some(handle) => handle,
            None => self.create(&value.key)?,
        };

        let name = HSTRING::from(&value.name);
        let kind = REG_VALUE_TYPE(value.data.kind);
        // SAFETY: the key is open for this, and the name and the bytes outlive the call.
        unsafe { RegSetValueExW(*handle, &name, None, kind, Some(&value.data.bytes)) }
            .ok()
            .map_err(failed(format!("writing the registry value {}", value.name)))
    }

    fn create(&self, key: &str) -> Result<Owned<HKEY>, Reason> {
        let path = HSTRING::from(format!("{}{key}", self.prefix));
        let mut handle = HKEY(null_mut());
        // SAFETY: the path and the handle outlive the call.
        unsafe {
            RegCreateKeyExW(
                self.root,
                &path,
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                None,
                &mut handle,
                None,
            )
        }
        .ok()
        .map_err(failed(format!("creating the registry key {key}")))?;

        // SAFETY: the call succeeded, so the handle is ours to close.
        Ok(unsafe { Owned::new(handle) })
    }

    /// Fine when the value is already gone.
    pub(super) fn delete(&self, key: &str, name: &str) -> Result<(), Reason> {
        let Some(handle) = self.open(key, KEY_QUERY_VALUE | KEY_SET_VALUE)? else {
            return Ok(());
        };

        // SAFETY: the key is open for this, and the name outlives the call.
        let result = unsafe { RegDeleteValueW(*handle, &HSTRING::from(name)) };
        unless_missing(result, format!("deleting the registry value {name}"))
    }

    /// Fine when the key is already gone.
    pub(super) fn delete_tree(&self, key: &str) -> Result<(), Reason> {
        let path = HSTRING::from(format!("{}{key}", self.prefix));
        // SAFETY: the path outlives the call.
        let result = unsafe { RegDeleteTreeW(self.root, &path) };

        unless_missing(result, format!("deleting the registry key {key}"))
    }

    pub(super) fn subkeys(&self, key: &str) -> Result<Vec<String>, Reason> {
        let Some(handle) = self.open(key, KEY_ENUMERATE_SUB_KEYS)? else {
            return Ok(Vec::new());
        };

        let mut names = Vec::new();
        for index in 0.. {
            let mut letters = [0_u16; LONGEST_KEY_NAME + 1];
            let mut letter_count = letters.len() as u32;
            let name = PWSTR(letters.as_mut_ptr());
            // SAFETY: the buffer is as long as the count says and outlives the call.
            let result = unsafe {
                RegEnumKeyExW(
                    *handle,
                    index,
                    Some(name),
                    &mut letter_count,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if result == ERROR_NO_MORE_ITEMS {
                break;
            }

            result
                .ok()
                .map_err(failed(format!("listing the registry key {key}")))?;
            names.push(String::from_utf16_lossy(&letters[..letter_count as usize]));
        }

        Ok(names)
    }
}

fn failed(action: String) -> impl FnOnce(Error) -> Reason {
    move |error| Reason::Registry { action, source: error.into() }
}

fn unless_missing(result: WIN32_ERROR, action: String) -> Result<(), Reason> {
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }

    result.ok().map_err(failed(action))
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegEnumValueW};

    use super::*;

    /// A root under the key of the current user that goes away with the test.
    pub(in crate::setup) struct Scratch {
        pub(in crate::setup) registry: Registry,
        name: String,
    }

    impl Scratch {
        pub(in crate::setup) fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!(
                r"Software\mic-settings-test-{}-{number}",
                std::process::id()
            );
            let registry = Registry {
                root: HKEY_CURRENT_USER,
                prefix: format!(r"{name}\"),
            };

            Self { registry, name }
        }

        /// The same root again, for a second user of it.
        pub(in crate::setup) fn reopen(&self) -> Registry {
            Registry {
                root: HKEY_CURRENT_USER,
                prefix: format!(r"{}\", self.name),
            }
        }

        /// Every key and value, by its path.
        pub(in crate::setup) fn snapshot(&self) -> BTreeMap<String, Option<Data>> {
            let mut found = BTreeMap::new();
            let mut waiting = vec![String::new()];
            while let Some(key) = waiting.pop() {
                for name in self.value_names(&key) {
                    let data = self.registry.read(&key, &name).unwrap();
                    found.insert(format!("{key}|{name}"), data);
                }
                for subkey in self.registry.subkeys(&key).unwrap() {
                    let path = format!(r"{key}\{subkey}")
                        .trim_start_matches('\\')
                        .to_owned();
                    found.insert(path.clone(), None);
                    waiting.push(path);
                }
            }

            found
        }

        fn value_names(&self, key: &str) -> Vec<String> {
            let Some(handle) = self.registry.open(key, KEY_QUERY_VALUE).unwrap() else {
                return Vec::new();
            };

            let mut names = Vec::new();
            loop {
                let mut letters = [0_u16; 300];
                let mut letter_count = letters.len() as u32;
                let name = Some(PWSTR(letters.as_mut_ptr()));
                let index = names.len() as u32;
                // SAFETY: the buffer is as long as the count says and outlives the call.
                let result = unsafe {
                    RegEnumValueW(
                        *handle,
                        index,
                        name,
                        &mut letter_count,
                        None,
                        None,
                        None,
                        None,
                    )
                };
                if result == ERROR_NO_MORE_ITEMS {
                    return names;
                }
                result.ok().unwrap();
                names.push(String::from_utf16_lossy(&letters[..letter_count as usize]));
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let path = HSTRING::from(&self.name);
            // SAFETY: the path outlives the call, and only this test uses the key.
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &path) };
        }
    }

    fn value(name: &str, data: Data) -> Value {
        Value {
            key: r"SOFTWARE\a\b".to_owned(),
            name: name.to_owned(),
            data,
        }
    }

    #[test]
    fn a_value_of_every_kind_comes_back_as_it_was_written() {
        let scratch = Scratch::new();
        let unusual = Data { kind: 3, bytes: vec![7; 5_000] };
        let empty = Data { kind: 1, bytes: Vec::new() };
        for data in [
            Data::text("grün"),
            Data::one_text_list("one"),
            Data::number(1),
            unusual,
            empty,
        ] {
            let value = value("name", data);
            scratch.registry.write(&value).unwrap();
            let read = scratch.registry.read(&value.key, &value.name).unwrap();
            assert_eq!(read, Some(value.data));
        }
    }

    #[test]
    fn texts_and_lists_end_the_way_windows_wants_them() {
        assert_eq!(Data::text("a").bytes, [97, 0, 0, 0]);
        assert_eq!(Data::one_text_list("a").bytes, [97, 0, 0, 0, 0, 0]);
        assert_eq!(Data::number(258).bytes, [2, 1, 0, 0]);
    }

    #[test]
    fn what_is_missing_reads_as_nothing_and_deletes_without_an_error() {
        let Scratch { registry, .. } = &Scratch::new();
        let key = r"SOFTWARE\a\b";
        assert_eq!(registry.read(key, "name").unwrap(), None);
        registry.delete(key, "name").unwrap();
        registry.delete_tree(key).unwrap();
        assert!(registry.subkeys(key).unwrap().is_empty());
        assert!(!registry.has_key(key).unwrap());

        registry.write(&value("other", Data::number(1))).unwrap();
        assert_eq!(registry.read(key, "name").unwrap(), None);
        registry.delete(key, "name").unwrap();
    }

    #[test]
    fn a_deleted_value_leaves_its_neighbours_and_a_deleted_tree_leaves_nothing() {
        let scratch = Scratch::new();
        let registry = &scratch.registry;
        for name in ["one", "two"] {
            registry.write(&value(name, Data::number(1))).unwrap();
        }
        registry.delete(r"SOFTWARE\a\b", "one").unwrap();
        assert!(registry.read(r"SOFTWARE\a\b", "one").unwrap().is_none());
        assert!(registry.read(r"SOFTWARE\a\b", "two").unwrap().is_some());

        assert_eq!(registry.subkeys(r"SOFTWARE\a").unwrap(), ["b"]);
        registry.delete_tree(r"SOFTWARE\a").unwrap();
        assert_eq!(scratch.snapshot().len(), 1, "only SOFTWARE is left");
    }

    #[test]
    fn a_refused_change_says_that_it_was_the_registry() {
        let scratch = Scratch::new();
        let too_long = value(&"a".repeat(20_000), Data::number(1));

        let reason = scratch.registry.write(&too_long).unwrap_err();
        assert!(matches!(reason, Reason::Registry { .. }), "{reason:?}");
    }
}
