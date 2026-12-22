[(comment) (multiline_comment)] @comment
(modifiers (attribute) @annotation)
(lambda_literal (statements)) @code

(class_declaration declaration_kind: "struct" name: (_) @name) @symbol.struct
(class_declaration declaration_kind: "class" name: (_) @name) @symbol.class
(class_declaration declaration_kind: "enum" name: (_) @name) @symbol.enum
(class_declaration declaration_kind: "actor" name: (_) @name) @symbol.actor
(class_declaration declaration_kind: "extension" name: (_) @name) @symbol.extension
(protocol_declaration name: (_) @name) @symbol.protocol
(typealias_declaration name: (type_identifier) @name) @symbol.type
(associatedtype_declaration name: (type_identifier) @name) @symbol.type
(macro_declaration (simple_identifier) @name definition: (_)? @body) @symbol.macro

(function_declaration name: [(simple_identifier) (custom_operator) (bang)
  "==" "!=" "===" "!==" "<" ">" "<=" ">=" "+" "-" "*" "/" "%" "+=" "-=" "*=" "/=" "%="
  "++" "--" "&" "|" "^" "~" "<<" ">>"] @name) @symbol.function
(protocol_function_declaration name: [(simple_identifier) (custom_operator) (bang)
  "==" "!=" "===" "!==" "<" ">" "<=" ">=" "+" "-" "*" "/" "%" "+=" "-=" "*=" "/=" "%="
  "++" "--" "&" "|" "^" "~" "<<" ">>"] @name) @symbol.method
(init_declaration) @symbol.constructor
(deinit_declaration) @symbol.destructor
(subscript_declaration (computed_property)? @body) @symbol.indexer

; No field behind it, or observers.
(protocol_property_declaration name: (pattern bound_identifier: (_) @name)) @symbol.property
(source_file (property_declaration name: (pattern bound_identifier: (_) @name)
  [(computed_property) (willset_didset_block)] @body) @symbol.property)
(class_body (property_declaration name: (pattern bound_identifier: (_) @name)
  [(computed_property) (willset_didset_block)] @body) @symbol.property)
(enum_class_body (property_declaration name: (pattern bound_identifier: (_) @name)
  [(computed_property) (willset_didset_block)] @body) @symbol.property)
; As a static final field in Java.
(property_declaration (modifiers (property_modifier "static"))
  (value_binding_pattern mutability: "let")
  name: (pattern bound_identifier: (_) @name)) @symbol.const
; Listed if the value takes several lines or has code in it.
(class_body (property_declaration name: (pattern bound_identifier: (_) @name)) @symbol.field)
(source_file (property_declaration name: (pattern bound_identifier: (_) @name)) @symbol.variable)
