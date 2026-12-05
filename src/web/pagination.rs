#[derive(Debug, Clone)]
pub struct Pagination {
    pub page: i64,
    pub total_pages: i64,
    pub total: i64,
    start: i64,
    end: i64,
    pub prev_url: Option<String>,
    pub next_url: Option<String>,
    pub show_total: bool,
    unit: &'static str,
}

impl Pagination {
    pub fn new(
        total: i64,
        page: i64,
        page_size: i64,
        unit: &'static str,
        url_for: impl Fn(i64) -> String,
    ) -> Self {
        let total_pages = total_pages(total, page_size.max(1));
        let page = page.max(1).min(total_pages);
        let offset = page.saturating_sub(1).saturating_mul(page_size);
        Self {
            page,
            total_pages,
            total,
            start: if total == 0 { 0 } else { offset + 1 },
            end: (offset + page_size).min(total),
            prev_url: (page > 1).then(|| url_for(page - 1)),
            next_url: (page < total_pages).then(|| url_for(page + 1)),
            show_total: true,
            unit,
        }
    }

    #[allow(dead_code, reason = "single-page pagination API")]
    pub fn single(total: i64, unit: &'static str) -> Self {
        Self {
            page: 1,
            total_pages: 1,
            total,
            start: if total == 0 { 0 } else { 1 },
            end: total,
            prev_url: None,
            next_url: None,
            show_total: false,
            unit,
        }
    }

    pub fn label(&self) -> String {
        if self.total == 0 {
            format!("0 {}", self.unit)
        } else {
            format!("{}–{} / {} {}", self.start, self.end, self.total, self.unit)
        }
    }
}

pub fn total_pages(total: i64, page_size: i64) -> i64 {
    ((total + page_size - 1) / page_size).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_page_past_the_end() {
        let p = Pagination::new(26, 99, 12, "show", |page| format!("/shows?page={page}"));
        assert_eq!(p.page, 3);
        assert_eq!(p.total_pages, 3);
        assert_eq!(p.label(), "25–26 / 26 show");
        assert!(p.next_url.is_none());
        assert_eq!(p.prev_url.as_deref(), Some("/shows?page=2"));
    }

    #[test]
    fn first_page_has_no_prev_link() {
        let p = Pagination::new(26, 1, 12, "show", |page| format!("/shows?page={page}"));
        assert_eq!(p.label(), "1–12 / 26 show");
        assert!(p.prev_url.is_none());
        assert_eq!(p.next_url.as_deref(), Some("/shows?page=2"));
    }

    #[test]
    fn empty_total_keeps_a_single_page() {
        let p = Pagination::new(0, 1, 12, "show", |page| format!("/shows?page={page}"));
        assert_eq!(p.total_pages, 1);
        assert_eq!(p.label(), "0 show");
    }

    #[test]
    fn single_renders_the_library_label() {
        let p = Pagination::single(7, "tập");
        assert_eq!(p.label(), "1–7 / 7 tập");
        assert!(!p.show_total);
    }
}
