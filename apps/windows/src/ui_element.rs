//! The candidate list as a TSF UI element. An application can draw the
//! candidates itself, as the Start menu's search box does: it reads them from
//! the element and tells the text service to show no window of its own.

use std::cell::RefCell;
use std::rc::Rc;

use crate::bindings::*;
use windows_core::*;

use crate::candidates;
use crate::com::answer;
use crate::listing::Page;
use crate::thread_bound::ThreadBound;

/// The page of candidates the element lists.
#[derive(Default)]
pub struct Listed {
    pub page: Page,
    /// Where the composition is on the screen, and whose window it is in.
    pub at: RECT,
    pub owner: Option<HWND>,
    /// Whether the text service's own window shows them; the application
    /// says no when it draws them itself.
    pub shown: bool,
}

impl Listed {
    /// Shows or hides the text service's own window to match.
    pub fn draw(&self) {
        if self.shown {
            candidates::show(self.page.clone(), self.at, self.owner);
        } else {
            candidates::hide();
        }
    }
}

#[implement(
    ITfCandidateListUIElementBehavior,
    ITfCandidateListUIElement,
    ITfUIElement
)]
pub struct CandidateList(ThreadBound<List>);

struct List {
    listed: Rc<RefCell<Listed>>,
    document: ITfDocumentMgr,
}

impl CandidateList {
    pub fn new(listed: Rc<RefCell<Listed>>, document: ITfDocumentMgr) -> Self {
        Self(ThreadBound::new(List { listed, document }))
    }

    fn list(&self) -> Result<&List> {
        self.0.get().ok_or(RPC_E_WRONG_THREAD.into())
    }

    fn read<T>(&self, read: impl FnOnce(&Listed) -> T) -> Result<T> {
        Ok(read(&self.list()?.listed.borrow()))
    }
}

/// Everything about the list may have changed with each update.
const UPDATED: u32 = (TF_CLUIE_DOCUMENTMGR
    | TF_CLUIE_COUNT
    | TF_CLUIE_SELECTION
    | TF_CLUIE_STRING
    | TF_CLUIE_PAGEINDEX
    | TF_CLUIE_CURRENTPAGE) as u32;

impl ITfUIElement_Impl for CandidateList_Impl {
    fn GetDescription(&self, description: *mut BSTR) -> HRESULT {
        answer(description, Ok(BSTR::from("候補")))
    }

    fn GetGUID(&self, guid: *mut GUID) -> HRESULT {
        answer(guid, Ok(crate::com::CANDIDATE_LIST_ELEMENT))
    }

    fn Show(&self, show: BOOL) -> HRESULT {
        self.list()
            .map(|list| {
                let mut listed = list.listed.borrow_mut();
                listed.shown = show.as_bool();
                listed.draw();
            })
            .into()
    }

    fn IsShown(&self, shown: *mut BOOL) -> HRESULT {
        answer(shown, self.read(|listed| listed.shown.into()))
    }
}

impl ITfCandidateListUIElement_Impl for CandidateList_Impl {
    fn GetUpdatedFlags(&self, flags: *mut u32) -> HRESULT {
        answer(flags, Ok(UPDATED))
    }

    fn GetDocumentMgr(&self, document: OutRef<ITfDocumentMgr>) -> HRESULT {
        self.list()
            .and_then(|list| document.write(Some(list.document.clone())))
            .into()
    }

    fn GetCount(&self, count: *mut u32) -> HRESULT {
        answer(count, self.read(|listed| listed.page.items.len() as u32))
    }

    fn GetSelection(&self, selected: *mut u32) -> HRESULT {
        answer(selected, self.read(|listed| listed.page.selected as u32))
    }

    fn GetString(&self, index: u32, string: *mut BSTR) -> HRESULT {
        let item = self.read(|listed| {
            let item = listed.page.items.get(index as usize)?;
            Some(BSTR::from(item.as_str()))
        });
        answer(
            string,
            item.and_then(|item| item.ok_or(E_INVALIDARG.into())),
        )
    }

    /// The core shows one page at a time: the list is that one page.
    fn GetPageIndex(&self, index: *mut u32, size: u32, count: *mut u32) -> HRESULT {
        if count.is_null() {
            return E_INVALIDARG;
        }
        unsafe { *count = 1 };
        if !index.is_null() && size >= 1 {
            unsafe { *index = 0 };
        }
        S_OK
    }

    fn SetPageIndex(&self, _index: *mut u32, _count: u32) -> HRESULT {
        S_OK
    }

    fn GetCurrentPage(&self, page: *mut u32) -> HRESULT {
        answer(page, Ok(0))
    }
}

/// Choosing from the application's own list goes through the keys, which
/// the core already takes; these are accepted and do nothing.
impl ITfCandidateListUIElementBehavior_Impl for CandidateList_Impl {
    fn SetSelection(&self, _index: u32) -> HRESULT {
        S_OK
    }

    fn Finalize(&self) -> HRESULT {
        S_OK
    }

    fn Abort(&self) -> HRESULT {
        S_OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands for the document: TSF makes one only on an interactive desktop.
    #[implement(ITfDocumentMgr)]
    struct Document;

    impl ITfDocumentMgr_Impl for Document_Impl {
        fn CreateContext(
            &self,
            _owner: TfClientId,
            _flags: u32,
            _unknown: Ref<IUnknown>,
            _context: OutRef<ITfContext>,
            _cookie: *mut TfEditCookie,
        ) -> HRESULT {
            E_FAIL
        }

        fn Push(&self, _context: Ref<ITfContext>) -> HRESULT {
            E_FAIL
        }

        fn Pop(&self, _flags: u32) -> HRESULT {
            E_FAIL
        }

        fn GetTop(&self) -> Result<ITfContext> {
            Err(E_FAIL.into())
        }

        fn GetBase(&self) -> Result<ITfContext> {
            Err(E_FAIL.into())
        }

        fn EnumContexts(&self) -> Result<IEnumTfContexts> {
            Err(E_FAIL.into())
        }
    }

    fn list_of(items: &[&str], selected: usize) -> (ITfCandidateListUIElement, ITfDocumentMgr) {
        let document: ITfDocumentMgr = Document.into();
        let listed = Listed {
            page: Page {
                items: items.iter().map(|item| item.to_string()).collect(),
                selected,
                ..Page::default()
            },
            shown: true,
            ..Listed::default()
        };
        let list = CandidateList::new(Rc::new(RefCell::new(listed)), document.clone());
        (list.into(), document)
    }

    #[test]
    fn an_application_reads_the_candidates() {
        let (list, document) = list_of(&["漢字", "感じ"], 1);
        unsafe {
            let mut count = 0;
            list.GetCount(&mut count).unwrap();
            assert_eq!(count, 2);

            let mut selected = 0;
            list.GetSelection(&mut selected).unwrap();
            assert_eq!(selected, 1);

            let mut string = BSTR::new();
            list.GetString(1, &mut string).unwrap();
            assert_eq!(string, "感じ");
            assert_eq!(list.GetString(2, &mut string), E_INVALIDARG);

            let mut of = None;
            list.GetDocumentMgr(&mut of).unwrap();
            assert_eq!(of, Some(document));

            let mut shown = BOOL::from(false);
            list.IsShown(&mut shown).unwrap();
            assert!(shown.as_bool());
        }
    }

    #[test]
    fn a_missing_place_for_the_answer_is_refused() {
        let (list, _document) = list_of(&["漢字"], 0);
        assert_eq!(unsafe { list.GetCount(std::ptr::null_mut()) }, E_POINTER);
    }

    #[test]
    fn another_thread_is_refused() {
        let (list, _document) = list_of(&["漢字"], 0);
        let address = list.as_raw() as usize;
        let answered = std::thread::spawn(move || {
            let raw = address as *mut std::ffi::c_void;
            // SAFETY: `list` outlives the thread, which is joined below.
            let list = unsafe { ITfCandidateListUIElement::from_raw_borrowed(&raw) }.unwrap();
            let mut count = 7;
            (unsafe { list.GetCount(&mut count) }, count)
        })
        .join()
        .unwrap();
        assert_eq!(answered, (RPC_E_WRONG_THREAD, 7));
    }
}
