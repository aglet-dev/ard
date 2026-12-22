[(line_comment) (block_comment)] @comment
(attribute_item) @attribute

(mod_item name: (_) @name) @symbol.module
(struct_item name: (_) @name) @symbol.struct
(enum_item name: (_) @name) @symbol.enum
(union_item name: (_) @name) @symbol.union
(trait_item name: (_) @name) @symbol.trait
(impl_item trait: (_)? @trait type: (_) @type) @symbol.impl
(function_item name: (_) @name) @symbol.function
(function_signature_item name: (_) @name) @symbol.function
(const_item name: (_) @name) @symbol.const
(static_item name: (_) @name) @symbol.static
(type_item name: (_) @name) @symbol.type
(associated_type name: (_) @name) @symbol.type
(macro_definition name: (_) @name) @symbol.macro
