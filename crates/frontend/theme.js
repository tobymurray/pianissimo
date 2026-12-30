// Apply the saved preference before the first paint. The app uses the same setter.
window.pianissimoTheme = (() => {
    const key = "pianissimo.theme";
    const root = document.documentElement;
    const browserColor = document.querySelector('meta[name="theme-color"]');
    const apply = (value) => {
        const theme = value === "light" ? "light" : "dark";
        root.dataset.theme = theme;
        browserColor.content = theme === "light" ? "#f7f4ed" : "#151917";
    };
    try {
        apply(localStorage.getItem(key));
    } catch {
        apply("dark");
    }
    return {
        get: () => root.dataset.theme,
        set: (value) => {
            apply(value);
            try {
                localStorage.setItem(key, root.dataset.theme);
            } catch {
                // Theme switching still works when browser storage is unavailable.
            }
        },
    };
})();
