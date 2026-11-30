use quote::quote;
use syn::ItemStruct;
use syn::parse::Parser;

use super::{MacroArgs, add_message_attrs, grpc_message_data_impl};

pub(crate) fn grpc_request(
    macro_args: MacroArgs,
    mut item_struct: ItemStruct,
) -> proc_macro2::TokenStream {
    let module = macro_args.module.to_string();
    let identity = macro_args.identity;
    let name = &item_struct.ident;
    let grpc_message_body = grpc_message_data_impl(name, &identity);

    let into_request_resource = match macro_args.module {
        super::Module::Naming => {
            quote! {
                fn request_resource(&self) -> Option<crate::api::plugin::RequestResource<'_>> {
                        Some(crate::api::plugin::RequestResource {
                            request_type: "Naming",
                            namespace: self.namespace.as_deref(),
                            group: self.group_name.as_deref(),
                            resource: self.service_name.as_deref()
                        })
                }
            }
        }
        super::Module::Config => {
            quote! {
                fn request_resource(&self) -> Option<crate::api::plugin::RequestResource<'_>> {
                        Some(crate::api::plugin::RequestResource {
                            request_type: "Config",
                            namespace: self.namespace.as_deref(),
                            group: self.group.as_deref(),
                            resource: self.data_id.as_deref()
                        })
                    }
            }
        }
        super::Module::Ai => {
            quote! {
                fn request_resource(&self) -> Option<crate::api::plugin::RequestResource<'_>> {
                    self.ai_request_resource()
                }
            }
        }
        _ => {
            quote! {
                fn request_resource(&self) -> Option<crate::api::plugin::RequestResource<'_>> {
                    None
                }
            }
        }
    };

    // add derive GrpcRequestMessage
    let grpc_message_request = quote! {

        impl crate::common::remote::grpc::message::GrpcRequestMessage for #name {

            fn header(&self, key: &str) -> Option<&String>{
                self.headers.get(key)
            }

            fn headers(&self) -> &::std::collections::HashMap<String, String> {
                &self.headers
            }

            fn take_headers(&mut self) -> ::std::collections::HashMap<String, String> {
                ::std::mem::take(&mut self.headers)
            }

            fn add_headers(&mut self, map: ::std::collections::HashMap<String, String>) {
                self.headers.extend(map.into_iter());
            }

            fn request_id(&self) -> Option<&String> {
                self.request_id.as_ref()
            }

            fn module(&self) -> &str {
                #module
            }

            #into_request_resource
        }
    };

    // add field
    if let syn::Fields::Named(ref mut fields) = item_struct.fields {
        let headers_field = syn::Field::parse_named
            .parse2(quote! {
                #[serde(default, deserialize_with = "crate::common::remote::grpc::message::deserialize_headers")]
                pub headers: ::std::collections::HashMap<String, String>
            })
            .expect("Failed to parse headers field for request struct");
        let request_id_field = syn::Field::parse_named
            .parse2(quote! {
                pub request_id: Option<String>
            })
            .expect("Failed to parse request_id field for request struct");

        fields.named.push(headers_field);
        fields.named.push(request_id_field);
    }

    add_message_attrs(&mut item_struct);

    match macro_args.module {
        super::Module::Naming => naming_request(&mut item_struct),
        super::Module::Config => config_request(&mut item_struct),
        _ => {}
    }

    quote! {
        #item_struct
        #grpc_message_body
        #grpc_message_request
    }
}

/// Naming request fields
fn naming_request(item_struct: &mut ItemStruct) {
    // add fields
    if let syn::Fields::Named(ref mut fields) = item_struct.fields {
        let namespace_field = syn::Field::parse_named
            .parse2(quote! {
                pub namespace: Option<String>
            })
            .expect("Failed to parse namespace field for request struct");
        let service_name_field = syn::Field::parse_named
            .parse2(quote! {
                pub service_name: Option<String>
            })
            .expect("Failed to parse service_name field for request struct");

        let group_name_field = syn::Field::parse_named
            .parse2(quote! {
                pub group_name: Option<String>
            })
            .expect("Failed to parse group_name field for request struct");

        fields.named.push(namespace_field);
        fields.named.push(service_name_field);
        fields.named.push(group_name_field);
    }
}

/// Config request fields
fn config_request(item_struct: &mut ItemStruct) {
    // add fields
    if let syn::Fields::Named(ref mut fields) = item_struct.fields {
        let namespace_field = syn::Field::parse_named
            .parse2(quote! {
                #[serde(rename = "tenant")]
                pub namespace: Option<String>
            })
            .expect("Failed to parse namespace field");
        let data_id_field = syn::Field::parse_named
            .parse2(quote! {
                pub data_id: Option<String>
            })
            .expect("Failed to parse data_id field");

        let group_field = syn::Field::parse_named
            .parse2(quote! {
                pub group: Option<String>
            })
            .expect("Failed to parse group field");

        fields.named.push(namespace_field);
        fields.named.push(data_id_field);
        fields.named.push(group_field);
    }
}
