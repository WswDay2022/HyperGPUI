use proc_macro::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Fields, Type, parse_macro_input, parse_quote};

pub fn derive_app_context(input: TokenStream) -> TokenStream {
    let ast = parse_macro_input!(input as DeriveInput);

    let app_field = match &ast.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => fields
                .named
                .iter()
                .find(|field| field.attrs.iter().any(|attr| attr.path().is_ident("app"))),
            _ => None,
        },
        _ => None,
    };
    let Some(app_field) = app_field else {
        return quote! {
            compile_error!("Derive must have an #[app] attribute to detect the &mut App field");
        }
        .into();
    };
    let app_variable = &app_field.ident;
    let app_type = match &app_field.ty {
        Type::Reference(reference) => &*reference.elem,
        ty => ty,
    };

    let type_name = &ast.ident;
    let (impl_generics, type_generics, where_clause) = ast.generics.split_for_impl();
    let mut ext_generics = ast.generics.clone();
    // Keep this impl conditional even for a concrete field of a type that only
    // implements the legacy AppContext operations.
    ext_generics
        .make_where_clause()
        .predicates
        .push(parse_quote!(for<'__hgpui_app_context> #app_type: hgpui::AppContextExt));
    let (_, _, ext_where_clause) = ext_generics.split_for_impl();

    let r#gen = quote! {
        impl #impl_generics hgpui::AppContext for #type_name #type_generics
        #where_clause
        {
            fn new<T: 'static>(
                &mut self,
                build_entity: impl FnOnce(&mut hgpui::Context<'_, T>) -> T,
            ) -> hgpui::Entity<T> {
                self.#app_variable.new(build_entity)
            }

            fn reserve_entity<T: 'static>(&mut self) -> hgpui::Reservation<T> {
                self.#app_variable.reserve_entity()
            }

            fn insert_entity<T: 'static>(
                &mut self,
                reservation: hgpui::Reservation<T>,
                build_entity: impl FnOnce(&mut hgpui::Context<'_, T>) -> T,
            ) -> hgpui::Entity<T> {
                self.#app_variable.insert_entity(reservation, build_entity)
            }

            fn update_entity<T, R>(
                &mut self,
                handle: &hgpui::Entity<T>,
                update: impl FnOnce(&mut T, &mut hgpui::Context<'_, T>) -> R,
            ) -> R
            where
                T: 'static,
            {
                self.#app_variable.update_entity(handle, update)
            }

            fn as_mut<'y, 'z, T>(
                &'y mut self,
                handle: &'z hgpui::Entity<T>,
            ) -> hgpui::GpuiBorrow<'y, T>
            where
                T: 'static,
            {
                self.#app_variable.as_mut(handle)
            }

            fn read_entity<T, R>(
                &self,
                handle: &hgpui::Entity<T>,
                read: impl FnOnce(&T, &hgpui::App) -> R,
            ) -> R
            where
                T: 'static,
            {
                self.#app_variable.read_entity(handle, read)
            }

            fn update_window<T, F>(&mut self, window: hgpui::AnyWindowHandle, f: F) -> hgpui::Result<T>
            where
                F: FnOnce(hgpui::AnyView, &mut hgpui::Window, &mut hgpui::App) -> T,
            {
                self.#app_variable.update_window(window, f)
            }

            fn with_window<R>(
                &mut self,
                entity_id: hgpui::EntityId,
                f: impl FnOnce(&mut hgpui::Window, &mut hgpui::App) -> R,
            ) -> Option<R>
            {
                self.#app_variable.with_window(entity_id, f)
            }

            fn read_window<T, R>(
                &self,
                window: &hgpui::WindowHandle<T>,
                read: impl FnOnce(hgpui::Entity<T>, &hgpui::App) -> R,
            ) -> hgpui::Result<R>
            where
                T: 'static,
            {
                self.#app_variable.read_window(window, read)
            }

            fn background_spawn<R>(&self, future: impl std::future::Future<Output = R> + Send + 'static) -> hgpui::Task<R>
            where
                R: Send + 'static,
            {
                self.#app_variable.background_spawn(future)
            }

            fn read_global<G, R>(&self, callback: impl FnOnce(&G, &hgpui::App) -> R) -> R
            where
                G: hgpui::Global,
            {
                self.#app_variable.read_global(callback)
            }
        }

        impl #impl_generics hgpui::AppContextExt for #type_name #type_generics
        #ext_where_clause
        {
            fn with_app_mut<__HgpuiResult>(
                &mut self,
                f: impl FnOnce(&mut hgpui::App) -> __HgpuiResult,
            ) -> __HgpuiResult {
                <#app_type as hgpui::AppContextExt>::with_app_mut(&mut self.#app_variable, f)
            }

            fn global_entities<__HgpuiEntity: 'static>(
                &self,
            ) -> impl Iterator<Item = hgpui::Entity<__HgpuiEntity>> {
                <#app_type as hgpui::AppContextExt>::global_entities(&self.#app_variable)
            }
        }
    };

    r#gen.into()
}
