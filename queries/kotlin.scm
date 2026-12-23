[(line_comment) (multiline_comment)] @comment
[(modifiers (annotation) @annotation) (parameter_modifiers (annotation) @annotation)]
(lambda_literal (statements)) @code
[(object_literal (class_body) @code) (anonymous_function (function_body) @code)]
; `get()` on a line of its own stands beside its property.
[(source_file [(getter (function_body)? @body) (setter (function_body)? @body)] @accessor)
 (class_body [(getter (function_body)? @body) (setter (function_body)? @body)] @accessor)
 (enum_class_body [(getter (function_body)? @body) (setter (function_body)? @body)] @accessor)]

(class_declaration "interface" (type_identifier) @name (class_body)? @body) @symbol.interface
(class_declaration "enum" (type_identifier) @name (enum_class_body)? @body) @symbol.enum
(class_declaration (modifiers (class_modifier "annotation"))
  (type_identifier) @name (class_body)? @body) @symbol.annotation
(class_declaration (type_identifier) @name (class_body)? @body) @symbol.class
(object_declaration (type_identifier) @name (class_body)? @body) @symbol.object
(companion_object (type_identifier)? @name (class_body)? @body) @symbol.object
(enum_entry (simple_identifier) @name (class_body) @body) @symbol.const
(type_alias (type_identifier) @name) @symbol.type
(secondary_constructor "{"? @body) @symbol.constructor

(class_body (function_declaration receiver: (_)? @receiver
  (simple_identifier) @name (function_body)? @body) @symbol.method)
(enum_class_body (function_declaration receiver: (_)? @receiver
  (simple_identifier) @name (function_body)? @body) @symbol.method)
(function_declaration receiver: (_)? @receiver
  (simple_identifier) @name (function_body)? @body) @symbol.function

(property_declaration (modifiers (property_modifier "const"))
  (variable_declaration (simple_identifier) @name)) @symbol.const
; No field behind it: it has accessors, or others are to implement it.
(property_declaration receiver: (_)? @receiver
  (variable_declaration (simple_identifier) @name)
  [(getter (function_body)) (setter (function_body))] @body) @symbol.property
(property_declaration (modifiers (inheritance_modifier "abstract")) receiver: (_)? @receiver
  (variable_declaration (simple_identifier) @name)) @symbol.property
(class_declaration "interface" (class_body (property_declaration receiver: (_)? @receiver
  (variable_declaration (simple_identifier) @name)) @symbol.property))
; There is one of each, as of a static final field in Java.
(object_declaration (class_body (property_declaration (binding_pattern_kind "val")
  receiver: (_)? @receiver (variable_declaration (simple_identifier) @name)) @symbol.const))
(companion_object (class_body (property_declaration (binding_pattern_kind "val")
  receiver: (_)? @receiver (variable_declaration (simple_identifier) @name)) @symbol.const))
; Listed if the value takes several lines or has code in it.
(class_body (property_declaration receiver: (_)? @receiver
  (variable_declaration (simple_identifier) @name)) @symbol.field)
(enum_class_body (property_declaration receiver: (_)? @receiver
  (variable_declaration (simple_identifier) @name)) @symbol.field)
(source_file (property_declaration receiver: (_)? @receiver
  (variable_declaration (simple_identifier) @name)) @symbol.variable)
