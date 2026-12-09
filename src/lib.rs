pub mod buffer;
pub mod completion;
pub mod config;
pub mod control;
pub mod history;
pub mod omemo;
pub mod openpgp;
pub mod secret;
pub mod spell;
pub mod terminal;
pub mod theme;
pub mod tui;
pub mod xmpp;

/// Сериализует тесты, мутирующие переменные окружения процесса.
///
/// `cargo test` гоняет `#[test]` в параллельных тредах одного процесса, а
/// `std::env::set_var`/`remove_var` меняют окружение глобально для всего
/// процесса. Тесты, читающие `HOME`/`XDG_*`/`TERM` и т.п., иначе гонятся
/// между собой. Захватите этот guard в начале такого теста — он держит
/// глобальный lock до конца области видимости (RAII), пропуская env-тесты
/// строго по одному.
#[cfg(test)]
pub(crate) struct EnvGuard(
    // Значение поля не читает никто — в этом и смысл RAII-хранителя: guard
    // держит lock до `Drop`. Компилатор этого не знает и считает поле мёртвым.
    #[allow(dead_code)]
    std::sync::MutexGuard<'static, ()>,
);

#[cfg(test)]
impl EnvGuard {
    pub(crate) fn lock() -> Self {
        static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        // Восстановление из poisoning: упавший тест не должен вешать весь набор.
        EnvGuard(ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner()))
    }
}
